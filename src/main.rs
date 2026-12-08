#![deny(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod blocks;
mod code_lang;
mod default_editor;
mod doc_store;
mod format;
mod history;
mod i18n;
mod mermaid;
mod rich_md;
mod selection;
mod settings;
mod slash;
mod table;
mod updater;

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use blocks::FenceKind;
use code_lang::{CodeLangPickerState, code_lang_picker_overlay, code_lang_trigger};
use doc_store::{
    BlockStore, ContentFingerprint, HashingIoWriter, LineEnding, fingerprint_str_with_ending,
    write_io_str_with_ending,
};
use format::{
    LinkPopoverState, SmartPasteOutcome, apply_rich_format, format_shortcut_for_key,
    format_toolbar_overlay, handle_smart_paste, is_image_path, markdown_image_for_path,
    rich_target_edit_mut, selection_range,
};
use i18n::{
    Language, error_open_dialog, error_read_file, error_save_dialog, error_save_file, expand_lines,
    jump_to_heading, strings, tab_words,
};
#[cfg(test)]
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rich_md::{
    EditorBlock, RichBlockKind, apply_block_input_rule, apply_inline_input_rule, merge_rich_edits,
    new_rich_edit, split_rich_edit,
};
#[cfg(all(unix, not(target_os = "macos")))]
use rune::WindowGeometry;
use rune::{
    Align, App, AppIcon, AppSpec, ChromeInsets, CloseResponse, Color, Cursor, Curve, Cx, Drag,
    DragAutoScroll, Easing, Edge, El, FileDialogOptions, FileDialogResult, GrowthSpec, HelpKey,
    Icon, Key, KeyEvent, MAX_LIST_LEVEL, Orientation, Phase, PointerButton, QuitResponse,
    RichStyle, ScrollSpec, Side, Spring, SpringPair, TextEdit, TextHighlight, TextStyle, Titlebar,
    Transition, Tx, Vec2, WindowPlacement, col, el, icon, memo, rich, row, set_app_icon_choice,
    text, text_input,
};
use rune_kit::shell::{
    TabDragState, TabItem, TabItemStatus, TabOrientation, TabOverflow, TabReorder, TabStrip,
    WindowTitlebar,
};
use rune_kit::{
    Button, ButtonVariant, CodeEditor, CodeFrame, CodeView, ControlSize, Dialog, DialogMetrics,
    IconButton, IconButtonVariant, Kit, Markdown, MarkdownStyle, Menu, MenuItem, ScrollBar,
    TextArea, TextAreaMetrics, glyphs,
};
use settings::{AppearanceSettings, SETTINGS_ICON, SettingsDialogState, Theme, settings_dialog};
use slash::{
    SlashCommand, active_slash_query, block_menu_overlay, filter_commands, slash_menu_overlay,
};
use table::{TableEditState, render_table_block, subtle_scrollbar_style, table_toolbar_overlay};

const COLLAPSED_CODE_HEIGHT: f32 = 176.0;
const COLLAPSE_LINE_COUNT: usize = 12;
const COLLAPSED_PREVIEW_LINES: usize = 14;
const MAX_RECENT_FILES: usize = 5;
const TITLEBAR_HEIGHT: f32 = 38.0;
pub(crate) const DEFAULT_WINDOW_WIDTH: f32 = 1280.0;
pub(crate) const DEFAULT_WINDOW_HEIGHT: f32 = 800.0;
pub(crate) const DEFAULT_WINDOW_SIZE: (f32, f32) = (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT);
const MIN_WINDOW_SIZE: (f32, f32) = (640.0, 480.0);
const MAX_WINDOW_SIZE: (f32, f32) = (16_384.0, 16_384.0);
const WINDOW_CONFIG_SAVE_DEBOUNCE_SECS: f64 = 0.5;
const INLINE_FINGERPRINT_MAX_BLOCKS: usize = 64;
const INLINE_FINGERPRINT_MAX_BYTES: usize = 8 * 1024;
const DIRTY_RECONCILE_DEBOUNCE_SECS: f64 = 0.35;

fn sanitize_window_size(width: Option<f32>, height: Option<f32>) -> Option<(f32, f32)> {
    let (w, h) = (width?, height?);
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((
        w.round().clamp(MIN_WINDOW_SIZE.0, MAX_WINDOW_SIZE.0),
        h.round().clamp(MIN_WINDOW_SIZE.1, MAX_WINDOW_SIZE.1),
    ))
}

fn logical_window_size(physical_size: (u32, u32), scale: f64) -> Option<(f32, f32)> {
    if physical_size.0 == 0 || physical_size.1 == 0 {
        return None;
    }
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    sanitize_window_size(
        Some((f64::from(physical_size.0) / scale) as f32),
        Some((f64::from(physical_size.1) / scale) as f32),
    )
}

fn startup_window_config(cfg: Option<&settings::PersistedConfig>) -> ((f32, f32), bool) {
    let size = cfg
        .and_then(|c| sanitize_window_size(c.window_width, c.window_height))
        .unwrap_or(DEFAULT_WINDOW_SIZE);
    let maximized = cfg.is_some_and(|c| c.window_maximized);
    (size, maximized)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn is_wayland_session() -> bool {
    if let Ok(backend) = std::env::var("WINIT_UNIX_BACKEND") {
        if backend.eq_ignore_ascii_case("x11") {
            return false;
        }
        if backend.eq_ignore_ascii_case("wayland") {
            return true;
        }
    }
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}
const PROSE_MAX_WIDTH: f32 = 760.0;
const GUTTER_WIDTH: f32 = 68.0;
const COLUMN_MAX_WIDTH: f32 = PROSE_MAX_WIDTH + GUTTER_WIDTH;
const OUTLINE_PANEL_WIDTH: f32 = 236.0;
const OUTLINE_MIN_WIDTH: f32 = 160.0;
const OUTLINE_MAX_WIDTH: f32 = 480.0;
const OUTLINE_MIN_CONTENT_WIDTH: f32 = 320.0;
const OUTLINE_DIVIDER_WIDTH: f32 = 1.0;
const OUTLINE_HANDLE_WIDTH: f32 = 8.0;
const OUTLINE_DIVIDER_ACTIVE_WIDTH: f32 = 2.0;
const OUTLINE_DRAWER_SPRING: Spring = Spring::new(0.28, 0.0);
const OUTLINE_MINIMAP_LEFT: f32 = 12.0;
const OUTLINE_MINIMAP_TOP: f32 = 62.0;
const OUTLINE_MINIMAP_CARD_WIDTH: f32 = 248.0;
const OUTLINE_SCROLL_SPY_OFFSET: f32 = 96.0;

const APP_ICON_LIGHT_PNG: &[u8] = include_bytes!("../assets/icon-light.png");
const APP_ICON_DARK_PNG: &[u8] = include_bytes!("../assets/icon-dark.png");

static MARKDOWN_MARK: Icon = Icon {
    name: "mdx-mark",
    view: 64.0,
    body: concat!(
        r#"<path d="M 19.8 3.0 H 54.4 C 57.5 3.0 58.0 4.9 55.7 7.2 L 18.2 44.7 C 15.8 47.1 12.8 47.1 10.0 45.2 L 5.0 41.8 C 3.4 40.7 3.0 39.0 3.0 36.8 V 22.8 C 3.0 16.0 10.5 6.8 19.8 3.0 Z" fill="currentColor"/>"#,
        r#"<path d="M 39.1 29.8 V 54.5 C 39.1 58.6 36.2 61.0 32.0 61.0 H 9.5 C 6.6 61.0 6.1 59.2 8.2 57.1 L 36.6 28.7 C 37.9 27.4 39.1 28.0 39.1 29.8 Z" fill="currentColor"/>"#,
        r#"<path d="M 42.1 25.0 C 42.1 22.2 44.0 19.4 46.8 17.8 C 48.6 16.8 50.8 17.2 52.8 18.6 L 58.8 22.8 C 60.2 23.8 61.0 25.4 61.0 27.6 V 38.5 C 61.0 47.8 52.6 57.0 44.8 60.3 C 43.1 61.0 42.1 60.1 42.1 58.3 Z" fill="currentColor"/>"#,
    ),
};

static SOURCE_CODE_ICON: Icon = Icon {
    name: "mdx-source-code",
    view: 24.0,
    body: r#"<path d="M8 8L3.5 12L8 16M16 8L20.5 12L16 16M13.5 5.5L10.5 18.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static PREVIEW_EYE_ICON: Icon = Icon {
    name: "mdx-preview-eye",
    view: 24.0,
    body: concat!(
        r#"<path d="M2 12s3.8-6.5 10-6.5S22 12 22 12s-3.8 6.5-10 6.5S2 12 2 12Z" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
        r#"<circle cx="12" cy="12" r="3" stroke="currentColor" stroke-width="1.8"/>"#,
    ),
};

static GRIP_ICON: Icon = Icon {
    name: "mdx-grip-dots",
    view: 16.0,
    body: concat!(
        r#"<circle cx="5.5" cy="3.5" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="10.5" cy="3.5" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="5.5" cy="8" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="10.5" cy="8" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="5.5" cy="12.5" r="1.15" fill="currentColor"/>"#,
        r#"<circle cx="10.5" cy="12.5" r="1.15" fill="currentColor"/>"#,
    ),
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DocumentMode {
    Preview,
    Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DocumentOrigin {
    Untitled,
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Heading {
    level: usize,
    text: String,
    #[cfg_attr(not(test), allow(dead_code))]
    offset: usize,
    key: String,
    block_id: u64,
    block_index: usize,
}

#[cfg(test)]
struct ParsedHeading {
    level: usize,
    text: String,
    offset: usize,
}

#[derive(Clone, Debug)]
struct BlockDragState {
    from: usize,
    origin_y: f32,
    target_slot: usize,
    moved: bool,
}

pub(crate) struct OpenDocument {
    pub(crate) edit: TextEdit,
    saved_fingerprint: ContentFingerprint,
    line_ending: LineEnding,
    origin: DocumentOrigin,
    mode: DocumentMode,
    outline_open: bool,
    expanded_code: Vec<u64>,
    pub(crate) copied_block: Option<u64>,
    pub(crate) blocks: BlockStore,
    next_block_id: u64,
    pub(crate) focused_block: Option<u64>,
    pub(crate) active_code_block: Option<u64>,
    pub(crate) slash_dismissed_block: Option<u64>,
    pub(crate) slash_selected: usize,
    pub(crate) link_popover: Option<LinkPopoverState>,
    pub(crate) format_block_picker: bool,
    pub(crate) code_lang_picker: Option<CodeLangPickerState>,
    pub(crate) fallback_edit: TextEdit,
    block_rects: HashMap<u64, [f32; 4]>,
    rich_field_doc_rects: HashMap<u64, [f32; 4]>,
    pub(crate) table_cell_doc_rects: HashMap<(u64, usize, usize), [f32; 4]>,
    canvas_y: f32,
    block_doc_y: HashMap<u64, f32>,
    active_heading: Option<String>,
    block_drag: Option<BlockDragState>,
    pub(crate) selection: Option<selection::PreviewSelection>,
    pub(crate) selection_drag: Option<selection::SelectionDrag>,
    pub(crate) block_menu: Option<usize>,
    structure_rev: u64,
    block_revs: HashMap<u64, u64>,
    cached_headings: Vec<Heading>,
    cached_row_keys: Vec<String>,
    cached_ordered_nums: Vec<Option<usize>>,
    cached_code_indices: Vec<Option<usize>>,
    cached_row_heights: Vec<f32>,
    cached_row_offsets: Vec<f32>,
    cached_dirty: bool,
    edit_rev: u64,
    saved_rev: Option<u64>,
    dirty_reconcile_pending: bool,
    dirty_reconcile_at: Option<f64>,
    history: history::DocumentHistory,
    pending_edit_snapshot: Option<(u64, EditorBlock, history::FocusAnchor)>,
    pending_source_snapshot: Option<(String, usize)>,
}

impl OpenDocument {
    fn new(contents: String, origin: DocumentOrigin) -> Self {
        let mode = match origin {
            DocumentOrigin::Untitled => DocumentMode::Source,
            DocumentOrigin::File(_) => DocumentMode::Preview,
        };
        let line_ending = LineEnding::detect(&contents);
        let saved_fingerprint = ContentFingerprint::of_str(&contents);
        let mut next_block_id = 1u64;
        let (edit, blocks) = match mode {
            DocumentMode::Source => {
                let mut e = TextEdit::new(contents);
                if matches!(origin, DocumentOrigin::Untitled) {
                    e.focused = true;
                }
                (e, BlockStore::empty())
            }
            DocumentMode::Preview => (
                TextEdit::new(""),
                BlockStore::from_markdown(contents, &mut next_block_id),
            ),
        };
        let mut doc = Self {
            edit,
            saved_fingerprint,
            line_ending,
            origin,
            mode,
            outline_open: false,
            expanded_code: Vec::new(),
            copied_block: None,
            blocks,
            next_block_id,
            focused_block: None,
            active_code_block: None,
            slash_dismissed_block: None,
            slash_selected: 0,
            link_popover: None,
            format_block_picker: false,
            code_lang_picker: None,
            fallback_edit: TextEdit::new(""),
            block_rects: HashMap::new(),
            rich_field_doc_rects: HashMap::new(),
            table_cell_doc_rects: HashMap::new(),
            canvas_y: TITLEBAR_HEIGHT + 1.0,
            block_doc_y: HashMap::new(),
            active_heading: None,
            block_drag: None,
            selection: None,
            selection_drag: None,
            block_menu: None,
            structure_rev: 1,
            block_revs: HashMap::new(),
            cached_headings: Vec::new(),
            cached_row_keys: Vec::new(),
            cached_ordered_nums: Vec::new(),
            cached_code_indices: Vec::new(),
            cached_row_heights: Vec::new(),
            cached_row_offsets: Vec::new(),
            cached_dirty: false,
            edit_rev: 0,
            saved_rev: Some(0),
            dirty_reconcile_pending: false,
            dirty_reconcile_at: None,
            history: history::DocumentHistory::default(),
            pending_edit_snapshot: None,
            pending_source_snapshot: None,
        };
        if doc.mode == DocumentMode::Preview {
            doc.refresh_block_metadata();
        }
        doc
    }

    fn alloc_block_id(&mut self) -> u64 {
        let id = self.next_block_id;
        self.next_block_id += 1;
        id
    }

    pub(crate) fn bump_block_rev(&mut self, block_id: u64) {
        let rev = self.block_revs.entry(block_id).or_insert(0);
        *rev = rev.wrapping_add(1);
    }

    pub(crate) fn refresh_single_block_metadata(&mut self, block_id: u64) {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return;
        };
        if self.cached_row_heights.len() != self.blocks.len()
            || self.cached_row_offsets.len() != self.blocks.len() + 1
            || self.cached_row_keys.len() != self.blocks.len()
        {
            self.refresh_block_metadata();
            return;
        }

        let new_h = self.blocks.estimate_slot_height(idx, false);
        let delta = new_h - self.cached_row_heights[idx];
        if delta != 0.0 {
            self.cached_row_heights[idx] = new_h;
            for off in &mut self.cached_row_offsets[idx + 1..] {
                *off += delta;
            }
        }

        let heading_now = self
            .blocks
            .heading_info_at(idx)
            .map(|(_, lvl, txt)| (lvl, txt.to_owned()));
        let existing_h_pos = self
            .cached_headings
            .iter()
            .position(|h| h.block_id == block_id);

        match (existing_h_pos, heading_now) {
            (Some(h_pos), Some((level, new_text))) => {
                let old_level = self.cached_headings[h_pos].level;
                if old_level != level {
                    self.refresh_block_metadata();
                    return;
                }
                let old_digest = fnv1a(&self.cached_headings[h_pos].text);
                let new_digest = fnv1a(&new_text);
                let had_collision = self.cached_headings.iter().enumerate().any(|(i, h)| {
                    i != h_pos && h.level == old_level && fnv1a(&h.text) == old_digest
                });
                let has_collision =
                    self.cached_headings.iter().enumerate().any(|(i, h)| {
                        i != h_pos && h.level == level && fnv1a(&h.text) == new_digest
                    });
                if had_collision || has_collision {
                    self.refresh_block_metadata();
                    return;
                }
                let key = format!("h{level}-{new_digest:016x}-0");
                let key_changed = self.cached_row_keys[idx] != key;
                self.cached_headings[h_pos].text = new_text;
                self.cached_headings[h_pos].key = key.clone();
                self.cached_row_keys[idx] = key;
                if key_changed {
                    self.structure_rev = self.structure_rev.wrapping_add(1);
                }
            }
            (None, None) => {}
            _ => {
                self.refresh_block_metadata();
            }
        }
    }

    pub(crate) fn refresh_block_metadata(&mut self) {
        let len = self.blocks.len();
        let mut occurrences: HashMap<(usize, u64), usize> = HashMap::new();
        let mut headings = Vec::new();
        let mut row_keys = Vec::with_capacity(len);
        let mut code_indices = Vec::with_capacity(len);
        let mut code_counter = 0usize;

        for idx in 0..len {
            if let Some((id, level, heading_text)) = self.blocks.heading_info_at(idx) {
                let digest = fnv1a(heading_text);
                let occ = occurrences.entry((level, digest)).or_insert(0);
                let key = format!("h{level}-{digest:016x}-{occ}");
                *occ += 1;
                headings.push(Heading {
                    level,
                    text: heading_text.to_owned(),
                    offset: 0,
                    key: key.clone(),
                    block_id: id,
                    block_index: idx,
                });
                row_keys.push(key);
                code_indices.push(None);
            } else if self.blocks.is_code_at(idx) {
                let id = self.blocks.id_at(idx).unwrap_or(0);
                row_keys.push(format!("doc-block-{id}"));
                code_indices.push(Some(code_counter));
                code_counter += 1;
            } else {
                let id = self.blocks.id_at(idx).unwrap_or(0);
                row_keys.push(format!("doc-block-{id}"));
                code_indices.push(None);
            }
        }

        let ordered_nums = self.blocks.compute_ordered_numbers();
        let row_heights = self.blocks.all_row_heights();
        let mut row_offsets = Vec::with_capacity(row_heights.len() + 1);
        row_offsets.push(0.0);
        let mut acc = 0.0f32;
        for &h in &row_heights {
            acc += h;
            row_offsets.push(acc);
        }
        let keys_changed = self.cached_row_keys != row_keys;
        self.cached_headings = headings;
        self.cached_row_keys = row_keys;
        self.cached_ordered_nums = ordered_nums;
        self.cached_code_indices = code_indices;
        self.cached_row_heights = row_heights;
        self.cached_row_offsets = row_offsets;
        if keys_changed {
            self.structure_rev = self.structure_rev.wrapping_add(1);
            self.block_revs.retain(|id, _| self.blocks.contains_id(*id));
            self.block_rects
                .retain(|id, _| self.blocks.contains_id(*id));
            self.rich_field_doc_rects
                .retain(|id, _| self.blocks.contains_id(*id));
            self.table_cell_doc_rects
                .retain(|(id, _, _), _| self.blocks.contains_id(*id));
            self.block_doc_y
                .retain(|id, _| self.blocks.contains_id(*id));
        }
    }

    fn active_heading_key(&self) -> Option<&str> {
        if let Some(active) = self.active_heading.as_deref()
            && self.cached_headings.iter().any(|h| h.key == active)
        {
            return Some(active);
        }
        self.cached_headings.first().map(|h| h.key.as_str())
    }

    fn update_active_heading_from_scroll(&mut self) -> bool {
        if self.cached_headings.is_empty() {
            let changed = self.active_heading.is_some();
            self.active_heading = None;
            return changed;
        }
        let reading_doc_y = (TITLEBAR_HEIGHT + OUTLINE_SCROLL_SPY_OFFSET) - self.canvas_y;
        let mut chosen = &self.cached_headings[0];
        for h in &self.cached_headings {
            let y = self
                .block_doc_y
                .get(&h.block_id)
                .copied()
                .unwrap_or_else(|| {
                    48.0 + self
                        .cached_row_offsets
                        .get(h.block_index)
                        .copied()
                        .unwrap_or(0.0)
                });
            if y <= reading_doc_y {
                chosen = h;
            } else {
                break;
            }
        }
        let next = Some(chosen.key.clone());
        if self.active_heading != next {
            self.active_heading = next;
            true
        } else {
            false
        }
    }

    fn is_small_document_for_inline_fingerprint(&self) -> bool {
        match self.mode {
            DocumentMode::Source => self.edit.text.len() <= INLINE_FINGERPRINT_MAX_BYTES,
            DocumentMode::Preview => self.blocks.len() <= INLINE_FINGERPRINT_MAX_BLOCKS,
        }
    }

    pub(crate) fn reconcile_dirty_flag(&mut self) {
        let cur_fp = match self.mode {
            DocumentMode::Source => fingerprint_str_with_ending(&self.edit.text, self.line_ending),
            DocumentMode::Preview => self
                .blocks
                .content_fingerprint_with_ending(self.line_ending),
        };
        let dirty = cur_fp != self.saved_fingerprint;
        self.cached_dirty = dirty;
        if !dirty {
            self.saved_rev = Some(self.edit_rev);
        } else if self.saved_rev == Some(self.edit_rev) {
            self.saved_rev = None;
        }
        self.dirty_reconcile_pending = false;
        self.dirty_reconcile_at = None;
    }

    fn refresh_dirty_after_edit(&mut self) {
        if self.saved_rev == Some(self.edit_rev) {
            self.cached_dirty = false;
            self.dirty_reconcile_pending = false;
            self.dirty_reconcile_at = None;
            return;
        }
        if self.is_small_document_for_inline_fingerprint() {
            self.reconcile_dirty_flag();
        } else {
            self.cached_dirty = true;
            self.dirty_reconcile_pending = true;
            self.dirty_reconcile_at = None;
        }
    }

    pub(crate) fn update_dirty_flag(&mut self) {
        self.reconcile_dirty_flag();
    }

    fn is_dirty(&self) -> bool {
        self.cached_dirty
    }

    #[cfg(test)]
    pub(crate) fn markdown_text(&self) -> String {
        match self.mode {
            DocumentMode::Source => self.edit.text.clone(),
            DocumentMode::Preview => self.blocks.to_markdown(),
        }
    }

    fn clear_history(&mut self) {
        self.history.clear();
        self.pending_edit_snapshot = None;
        self.pending_source_snapshot = None;
    }

    pub(crate) fn current_focus_anchor(&self) -> Option<history::FocusAnchor> {
        if self.mode == DocumentMode::Source {
            return Some(history::FocusAnchor::Source {
                caret: self.edit.focus.min(self.edit.text.len()),
            });
        }
        let fid = self.focused_block?;
        self.blocks
            .with_block_by_id(fid, self.focused_block, |block| match block {
                EditorBlock::Rich { edit, .. } => Some(history::FocusAnchor::Rich {
                    block_id: fid,
                    caret: edit.focus.min(edit.text.len()),
                }),
                EditorBlock::Code { edit, .. } => Some(history::FocusAnchor::Code {
                    block_id: fid,
                    caret: edit.focus.min(edit.text.len()),
                }),
                EditorBlock::Table { table, .. } => {
                    let (r, c) = table.active_cell;
                    let caret = table.cell(r, c).map_or(0, |e| e.focus.min(e.text.len()));
                    Some(history::FocusAnchor::Table {
                        block_id: fid,
                        cell: (r, c),
                        caret,
                    })
                }
                EditorBlock::Rule { .. } | EditorBlock::Html { .. } => None,
            })
            .flatten()
    }

    pub(crate) fn ensure_edit_snapshot(
        &mut self,
        block_id: u64,
        table_cell: Option<(usize, usize)>,
    ) {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return;
        };
        if let Some((snap_id, _, anchor)) = &mut self.pending_edit_snapshot
            && *snap_id == block_id
            && anchor.table_cell() == table_cell
        {
            if let Some(current_anchor) = self
                .blocks
                .with_block(idx, self.focused_block, |b| match (b, table_cell) {
                    (EditorBlock::Rich { edit, .. }, None) => Some(history::FocusAnchor::Rich {
                        block_id,
                        caret: edit.focus.min(edit.text.len()),
                    }),
                    (EditorBlock::Code { edit, .. }, None) => Some(history::FocusAnchor::Code {
                        block_id,
                        caret: edit.focus.min(edit.text.len()),
                    }),
                    (EditorBlock::Table { table, .. }, Some((r, c))) => {
                        let caret = table.cell(r, c).map_or(0, |e| e.focus.min(e.text.len()));
                        Some(history::FocusAnchor::Table {
                            block_id,
                            cell: (r, c),
                            caret,
                        })
                    }
                    _ => None,
                })
                .flatten()
            {
                *anchor = current_anchor;
            }
            return;
        }
        let Some(block) = self.blocks.snapshot_block(idx) else {
            return;
        };
        let anchor = match (&block, table_cell) {
            (EditorBlock::Rich { edit, .. }, None) => history::FocusAnchor::Rich {
                block_id,
                caret: edit.focus.min(edit.text.len()),
            },
            (EditorBlock::Code { edit, .. }, None) => history::FocusAnchor::Code {
                block_id,
                caret: edit.focus.min(edit.text.len()),
            },
            (EditorBlock::Table { table, .. }, Some((r, c))) => {
                let caret = table.cell(r, c).map_or(0, |e| e.focus.min(e.text.len()));
                history::FocusAnchor::Table {
                    block_id,
                    cell: (r, c),
                    caret,
                }
            }
            _ => return,
        };
        self.pending_edit_snapshot = Some((block_id, block, anchor));
    }

    pub(crate) fn commit_edit_snapshot(
        &mut self,
        block_id: u64,
        table_cell: Option<(usize, usize)>,
        coalesce: bool,
    ) {
        let before_rev = self.edit_rev.saturating_sub(1);
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            self.pending_edit_snapshot = None;
            return;
        };
        let Some(after_block) = self.blocks.snapshot_block(idx) else {
            self.pending_edit_snapshot = None;
            return;
        };
        let after_focus = match (&after_block, table_cell) {
            (EditorBlock::Rich { edit, .. }, None) => Some(history::FocusAnchor::Rich {
                block_id,
                caret: edit.focus.min(edit.text.len()),
            }),
            (EditorBlock::Code { edit, .. }, None) => Some(history::FocusAnchor::Code {
                block_id,
                caret: edit.focus.min(edit.text.len()),
            }),
            (EditorBlock::Table { table, .. }, Some((r, c))) => {
                let caret = table.cell(r, c).map_or(0, |e| e.focus.min(e.text.len()));
                Some(history::FocusAnchor::Table {
                    block_id,
                    cell: (r, c),
                    caret,
                })
            }
            _ => self.current_focus_anchor(),
        };
        if let Some((snap_id, before_block, before_focus)) = self.pending_edit_snapshot.take()
            && snap_id == block_id
            && before_focus.table_cell() == table_cell
        {
            self.history.push(history::HistoryEntry {
                before_rev,
                after_rev: self.edit_rev,
                op: history::HistoryOp::SpliceBlocks {
                    index: idx,
                    before: vec![before_block],
                    after: vec![after_block.clone()],
                },
                before_focus: Some(before_focus),
                after_focus,
                coalesce_key: coalesce.then_some(block_id),
                timestamp_ms: now_ms(),
            });
        }
        if let Some(af) = after_focus {
            self.pending_edit_snapshot = Some((block_id, after_block, af));
        }
    }

    pub(crate) fn snapshot_block_for_history(
        &self,
        block_id: u64,
    ) -> Option<(usize, EditorBlock, Option<history::FocusAnchor>, u64)> {
        let idx = self.blocks.position_by_id(block_id)?;
        let before = self.blocks.snapshot_block(idx)?;
        Some((idx, before, self.current_focus_anchor(), self.edit_rev))
    }

    pub(crate) fn record_block_history(
        &mut self,
        snap: Option<(usize, EditorBlock, Option<history::FocusAnchor>, u64)>,
        coalesce: bool,
    ) {
        let Some((idx, before, before_focus, before_rev)) = snap else {
            return;
        };
        if self.edit_rev == before_rev {
            return;
        }
        let Some(after) = self.blocks.snapshot_block(idx) else {
            self.pending_edit_snapshot = None;
            return;
        };
        let block_id = after.id();
        self.pending_edit_snapshot = None;
        self.history.push(history::HistoryEntry {
            before_rev,
            after_rev: self.edit_rev,
            op: history::HistoryOp::SpliceBlocks {
                index: idx,
                before: vec![before],
                after: vec![after],
            },
            before_focus,
            after_focus: self.current_focus_anchor(),
            coalesce_key: coalesce.then_some(block_id),
            timestamp_ms: now_ms(),
        });
    }

    pub(crate) fn begin_splice_history(
        &self,
        start: usize,
        end_exclusive: usize,
    ) -> (usize, Vec<EditorBlock>, Option<history::FocusAnchor>, u64) {
        let before = self.blocks.snapshot_range(start..end_exclusive);
        (start, before, self.current_focus_anchor(), self.edit_rev)
    }

    pub(crate) fn finish_splice_history(
        &mut self,
        token: (usize, Vec<EditorBlock>, Option<history::FocusAnchor>, u64),
        after_end: usize,
    ) {
        let (index, before, before_focus, before_rev) = token;
        if self.edit_rev == before_rev {
            return;
        }
        let after = self.blocks.snapshot_range(index..after_end);
        self.pending_edit_snapshot = None;
        self.history.push(history::HistoryEntry {
            before_rev,
            after_rev: self.edit_rev,
            op: history::HistoryOp::SpliceBlocks {
                index,
                before,
                after,
            },
            before_focus,
            after_focus: self.current_focus_anchor(),
            coalesce_key: None,
            timestamp_ms: now_ms(),
        });
    }

    fn ensure_source_snapshot(&mut self) {
        let caret = self.edit.focus.min(self.edit.text.len());
        match &mut self.pending_source_snapshot {
            Some((prev_text, prev_caret)) if *prev_text == self.edit.text => {
                *prev_caret = caret;
            }
            slot => {
                *slot = Some((self.edit.text.clone(), caret));
            }
        }
    }

    fn commit_source_snapshot(&mut self) {
        let before_rev = self.edit_rev;
        self.mark_source_modified();
        let after = self.edit.text.clone();
        let after_caret = self.edit.focus.min(after.len());
        if let Some((before, before_caret)) = self.pending_source_snapshot.take()
            && before != after
        {
            self.history.push(history::HistoryEntry {
                before_rev,
                after_rev: self.edit_rev,
                op: history::HistoryOp::SourceText {
                    before,
                    after: after.clone(),
                },
                before_focus: Some(history::FocusAnchor::Source {
                    caret: before_caret,
                }),
                after_focus: Some(history::FocusAnchor::Source { caret: after_caret }),
                coalesce_key: Some(u64::MAX),
                timestamp_ms: now_ms(),
            });
        }
        self.pending_source_snapshot = Some((after, after_caret));
    }

    fn restore_focus_anchor(&mut self, anchor: Option<history::FocusAnchor>, tx: &mut Tx) {
        self.clear_editor_focus();
        match anchor {
            Some(history::FocusAnchor::Rich { block_id, caret }) => {
                if self.blocks.contains_id(block_id) {
                    self.focus_rich_block(block_id, Some(caret));
                    self.bump_block_rev(block_id);
                    tx.focus(format!("rich-block-{block_id}"), false);
                } else {
                    tx.blur();
                }
            }
            Some(history::FocusAnchor::Code { block_id, caret }) => {
                if let Some(EditorBlock::Code { edit, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                {
                    let clamped = edit.text.floor_char_boundary(caret.min(edit.text.len()));
                    edit.set_caret(clamped);
                    edit.focused = true;
                    self.focused_block = Some(block_id);
                    self.active_code_block = Some(block_id);
                    self.bump_block_rev(block_id);
                    tx.focus(format!("code-editor-{block_id}/input"), false);
                } else {
                    tx.blur();
                }
            }
            Some(history::FocusAnchor::Table {
                block_id,
                cell: (r, c),
                caret,
            }) => {
                if let Some(EditorBlock::Table { table, .. }) =
                    self.blocks.materialize_by_id_mut(block_id)
                {
                    table.focus_cell_at(block_id, r, c, caret);
                    self.focused_block = Some(block_id);
                    self.bump_block_rev(block_id);
                    tx.focus(table::cell_key(block_id, r, c), false);
                } else {
                    tx.blur();
                }
            }
            Some(history::FocusAnchor::Source { caret }) => {
                let clamped = self
                    .edit
                    .text
                    .floor_char_boundary(caret.min(self.edit.text.len()));
                self.edit.set_caret(clamped);
                self.edit.focused = true;
                tx.focus("source-editor", false);
            }
            None => {
                tx.blur();
            }
        }
    }

    pub(crate) fn apply_undo(&mut self, tx: &mut Tx) -> bool {
        let Some(entry) = self.history.pop_undo() else {
            return false;
        };
        match (self.mode, entry.op) {
            (
                DocumentMode::Preview,
                history::HistoryOp::SpliceBlocks {
                    index,
                    before,
                    after,
                },
            ) => {
                self.blocks.splice_blocks(index, after.len(), before);
            }
            (DocumentMode::Preview, history::HistoryOp::MoveBlock { from, to }) => {
                self.blocks.move_block(to, from);
            }
            (DocumentMode::Source, history::HistoryOp::SourceText { before, .. }) => {
                self.edit = TextEdit::new(before);
            }
            _ => return false,
        }
        self.selection = None;
        self.selection_drag = None;
        self.copied_block = None;
        self.pending_edit_snapshot = None;
        self.pending_source_snapshot = None;
        self.edit_rev = entry.before_rev;
        if self.mode == DocumentMode::Preview {
            self.clear_layout_caches();
            self.refresh_block_metadata();
        }
        self.restore_focus_anchor(entry.before_focus, tx);
        self.refresh_dirty_after_edit();
        true
    }

    pub(crate) fn apply_redo(&mut self, tx: &mut Tx) -> bool {
        let Some(entry) = self.history.pop_redo() else {
            return false;
        };
        match (self.mode, entry.op) {
            (
                DocumentMode::Preview,
                history::HistoryOp::SpliceBlocks {
                    index,
                    before,
                    after,
                },
            ) => {
                self.blocks.splice_blocks(index, before.len(), after);
            }
            (DocumentMode::Preview, history::HistoryOp::MoveBlock { from, to }) => {
                self.blocks.move_block(from, to);
            }
            (DocumentMode::Source, history::HistoryOp::SourceText { after, .. }) => {
                self.edit = TextEdit::new(after);
            }
            _ => return false,
        }
        self.selection = None;
        self.selection_drag = None;
        self.copied_block = None;
        self.pending_edit_snapshot = None;
        self.pending_source_snapshot = None;
        self.edit_rev = entry.after_rev;
        if self.mode == DocumentMode::Preview {
            self.clear_layout_caches();
            self.refresh_block_metadata();
        }
        self.restore_focus_anchor(entry.after_focus, tx);
        self.refresh_dirty_after_edit();
        true
    }

    pub(crate) fn switch_to_source(&mut self) {
        if self.mode == DocumentMode::Source {
            return;
        }
        self.selection = None;
        self.selection_drag = None;
        self.clear_editor_focus();
        self.clear_history();
        let text = self.blocks.to_markdown();
        self.edit = TextEdit::new(text);
        self.blocks.clear();
        self.outline_open = false;
        self.mode = DocumentMode::Source;
        self.update_dirty_flag();
    }

    pub(crate) fn switch_to_preview(&mut self) {
        if self.mode == DocumentMode::Preview {
            return;
        }
        self.selection = None;
        self.selection_drag = None;
        self.clear_editor_focus();
        self.clear_history();
        let text = std::mem::take(&mut self.edit.text);
        self.edit = TextEdit::new("");
        self.blocks = BlockStore::from_markdown(text, &mut self.next_block_id);
        self.mode = DocumentMode::Preview;
        self.refresh_block_metadata();
        self.update_dirty_flag();
    }

    pub(crate) fn mark_blocks_modified(&mut self) {
        self.blocks.mark_touched();
        self.copied_block = None;
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.refresh_dirty_after_edit();
    }

    pub(crate) fn mark_source_modified(&mut self) {
        self.copied_block = None;
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.refresh_dirty_after_edit();
    }

    pub(crate) fn clear_editor_focus(&mut self) {
        self.blocks.clear_focus();
        self.focused_block = None;
        self.active_code_block = None;
        self.link_popover = None;
        self.format_block_picker = false;
        self.code_lang_picker = None;
        self.block_menu = None;
        self.block_drag = None;
    }

    pub(crate) fn set_code_block_language(&mut self, block_id: u64, lang: &str) -> bool {
        let snap = self.snapshot_block_for_history(block_id);
        let trimmed = lang.split_whitespace().next().unwrap_or("").trim();
        let next_lang = if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("plain")
            || trimmed.eq_ignore_ascii_case("plaintext")
            || trimmed.eq_ignore_ascii_case("text")
            || trimmed.eq_ignore_ascii_case("txt")
        {
            None
        } else {
            Some(trimmed.to_owned())
        };
        let Some(EditorBlock::Code {
            language, fence, ..
        }) = self.blocks.materialize_by_id_mut(block_id)
        else {
            return false;
        };
        let was_mermaid = mermaid::is_mermaid_language(language.as_deref());
        let now_mermaid = mermaid::is_mermaid_language(next_lang.as_deref());
        *language = next_lang.clone();
        blocks::set_fence_language(fence, next_lang.as_deref());
        self.bump_block_rev(block_id);
        if was_mermaid != now_mermaid {
            self.refresh_block_metadata();
        }
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        true
    }

    fn focus_rich_block(&mut self, block_id: u64, caret: Option<usize>) {
        self.selection = None;
        self.selection_drag = None;
        self.blocks.clear_focus_except(Some(block_id));
        if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_by_id_mut(block_id) {
            edit.focused = true;
            if let Some(pos) = caret {
                let clamped = edit.text.floor_char_boundary(pos.min(edit.text.len()));
                edit.set_caret(clamped);
            }
        }
        self.focused_block = Some(block_id);
        self.active_code_block = None;
        self.link_popover = None;
        self.format_block_picker = false;
        self.code_lang_picker = None;
        self.block_menu = None;
    }

    fn cleanup_removed_block(&mut self, removed_id: u64) {
        if self.focused_block == Some(removed_id) {
            self.focused_block = None;
        }
        if self.active_code_block == Some(removed_id) {
            self.active_code_block = None;
        }
        self.expanded_code.retain(|id| *id != removed_id);
        if self.copied_block == Some(removed_id) {
            self.copied_block = None;
        }
    }

    fn rich_field_window_rect(&self, block_id: u64) -> Option<[f32; 4]> {
        self.rich_field_doc_rects
            .get(&block_id)
            .map(|r| [r[0], r[1] + self.canvas_y, r[2], r[3]])
    }

    pub(crate) fn table_cell_window_rect(
        &self,
        block_id: u64,
        r: usize,
        c: usize,
    ) -> Option<[f32; 4]> {
        self.table_cell_doc_rects
            .get(&(block_id, r, c))
            .map(|rect| [rect[0], rect[1] + self.canvas_y, rect[2], rect[3]])
    }

    fn hit_test_table_cell(
        &self,
        block_id: u64,
        wx: f32,
        wy: f32,
    ) -> Option<(usize, usize, [f32; 4])> {
        let mut candidates: Vec<(usize, usize, [f32; 4])> = self
            .table_cell_doc_rects
            .iter()
            .filter(|((id, _, _), _)| *id == block_id)
            .map(|((_, r, c), rect)| (*r, *c, [rect[0], rect[1] + self.canvas_y, rect[2], rect[3]]))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        candidates.sort_unstable_by_key(|(r, c, _)| (*r, *c));
        for &(r, c, rect) in &candidates {
            if wx >= rect[0] && wx <= rect[0] + rect[2] && wy >= rect[1] && wy <= rect[1] + rect[3]
            {
                return Some((r, c, rect));
            }
        }
        let mut best: Option<(f32, usize, usize, [f32; 4])> = None;
        for (r, c, rect) in candidates {
            let dx = (rect[0] - wx).max(wx - (rect[0] + rect[2])).max(0.0);
            let dy = (rect[1] - wy).max(wy - (rect[1] + rect[3])).max(0.0);
            let dist = dy * 1000.0 + dx;
            if best.is_none_or(|(bd, ..)| dist < bd) {
                best = Some((dist, r, c, rect));
            }
        }
        best.map(|(_, r, c, rect)| (r, c, rect))
    }

    #[allow(clippy::too_many_arguments)]
    fn hit_test_table_cell_offset(
        &self,
        block_id: u64,
        r: usize,
        c: usize,
        rect: [f32; 4],
        wx: f32,
        wy: f32,
        sans: &str,
        mono: &str,
        rich_style: RichStyle,
        k: &Kit,
    ) -> usize {
        self.blocks
            .with_block_by_id(block_id, self.focused_block, |b| match b {
                EditorBlock::Table { table, .. } => table.cell(r, c).map(|cell| {
                    let style = table::cell_text_style(r == 0, k);
                    let col_align = table
                        .alignments
                        .get(c)
                        .copied()
                        .unwrap_or(table::TableAlign::None)
                        .to_rune_align();
                    hit_test_rich_edit(
                        cell,
                        style,
                        rich_style,
                        col_align,
                        true,
                        sans,
                        mono,
                        (rect[2] - 2.0 * table::CELL_PAD_X).max(1.0),
                        (rect[3] - 2.0 * table::CELL_PAD_Y).max(1.0),
                        (wx - rect[0] - table::CELL_PAD_X).max(0.0),
                        (wy - rect[1] - table::CELL_PAD_Y).max(0.0),
                    )
                }),
                _ => None,
            })
            .flatten()
            .unwrap_or(0)
    }

    pub(crate) fn shift_anchor(&self) -> Option<selection::DocPoint> {
        self.selection
            .as_ref()
            .map(|sel| match sel {
                selection::PreviewSelection::Blocks(b) => b.anchor,
                selection::PreviewSelection::TableCells(t) => selection::DocPoint {
                    block_id: t.block_id,
                    offset: 1,
                },
            })
            .or_else(|| {
                self.focused_block.map(|fid| {
                    let offset = self
                        .blocks
                        .with_block_by_id(fid, self.focused_block, |b| {
                            b.rich_edit().map_or(1, |e| e.anchor)
                        })
                        .unwrap_or(1);
                    selection::DocPoint {
                        block_id: fid,
                        offset,
                    }
                })
            })
    }

    fn atomic_drag_start(&mut self, block_id: u64, d: &Drag, tx: &mut Tx) {
        if d.phase != Phase::Down || d.touch() {
            return;
        }
        if tx.mods().shift
            && let Some(anchor) = self.shift_anchor()
            && anchor.block_id != block_id
        {
            self.selection = Some(selection::PreviewSelection::Blocks(
                selection::MultiBlockSelection {
                    anchor,
                    focus: selection::DocPoint {
                        block_id,
                        offset: 1,
                    },
                },
            ));
            self.selection_drag = None;
            self.clear_editor_focus();
            tx.blur();
            return;
        }
        let start_window = self
            .block_window_rect(block_id)
            .map_or([d.start_x, d.start_y], |r| {
                [r[0] + d.start_x, r[1] + d.start_y]
            });
        self.selection_drag = Some(selection::SelectionDrag::AtomicBlock {
            block_id,
            start_window,
            active_multi: false,
        });
    }

    fn block_window_rect(&self, block_id: u64) -> Option<[f32; 4]> {
        let is_rich = self
            .blocks
            .position_by_id(block_id)
            .is_some_and(|i| self.blocks.is_rich_at(i));
        if is_rich && let Some(rect) = self.rich_field_window_rect(block_id) {
            return Some(rect);
        }
        let r = self.block_rects.get(&block_id)?;
        let y = self
            .block_doc_y
            .get(&block_id)
            .map_or(r[1], |doc_y| *doc_y + self.canvas_y);
        Some([r[0], y, r[2], r[3]])
    }

    fn hit_test_doc_point(
        &self,
        wx: f32,
        wy: f32,
        sans: &str,
        mono: &str,
        rich_style: RichStyle,
        k: &Kit,
    ) -> Option<selection::DocPoint> {
        let mut mounted: Vec<(usize, u64, [f32; 4])> = Vec::new();
        for &block_id in self.block_rects.keys() {
            if let Some(idx) = self.blocks.position_by_id(block_id)
                && let Some(rect) = self.block_window_rect(block_id)
            {
                mounted.push((idx, block_id, rect));
            }
        }
        if mounted.is_empty() {
            for &block_id in self.rich_field_doc_rects.keys() {
                if let Some(idx) = self.blocks.position_by_id(block_id)
                    && let Some(rect) = self.rich_field_window_rect(block_id)
                {
                    mounted.push((idx, block_id, rect));
                }
            }
        }
        if mounted.is_empty() {
            return None;
        }
        mounted.sort_unstable_by_key(|(idx, _, _)| *idx);

        let first = mounted[0];
        let last = *mounted.last()?;
        let (target_idx, target_id, target_rect, edge_hint) = if wy <= first.2[1] {
            (first.0, first.1, first.2, Some(false))
        } else if wy >= last.2[1] + last.2[3] {
            (last.0, last.1, last.2, Some(true))
        } else {
            let mut chosen = None;
            for i in 0..mounted.len() {
                let cur = mounted[i];
                let r = cur.2;
                if wy >= r[1] && wy <= r[1] + r[3] {
                    chosen = Some((cur.0, cur.1, r, None));
                    break;
                }
                if i + 1 < mounted.len() {
                    let next = mounted[i + 1];
                    let prev_bottom = r[1] + r[3];
                    let next_top = next.2[1];
                    if wy > prev_bottom && wy < next_top {
                        if wy < (prev_bottom + next_top) * 0.5 {
                            chosen = Some((cur.0, cur.1, r, Some(true)));
                        } else {
                            chosen = Some((next.0, next.1, next.2, Some(false)));
                        }
                        break;
                    }
                }
            }
            chosen.unwrap_or((last.0, last.1, last.2, Some(true)))
        };

        self.blocks
            .with_block(target_idx, self.focused_block, |block| match block {
                EditorBlock::Rich { kind, edit, .. } => {
                    let r = self
                        .rich_field_window_rect(target_id)
                        .unwrap_or(target_rect);
                    let offset = match edge_hint {
                        Some(false) => 0,
                        Some(true) => edit.text.len(),
                        None if wy <= r[1] => 0,
                        None if wy >= r[1] + r[3] => edit.text.len(),
                        None => hit_test_rich_edit(
                            edit,
                            rich_text_style(*kind, k),
                            rich_style,
                            Align::Start,
                            false,
                            sans,
                            mono,
                            r[2],
                            r[3],
                            wx - r[0],
                            wy - r[1],
                        ),
                    };
                    selection::DocPoint {
                        block_id: target_id,
                        offset,
                    }
                }
                _ => {
                    let offset = match edge_hint {
                        Some(false) => 0,
                        Some(true) => usize::MAX,
                        None => 1,
                    };
                    selection::DocPoint {
                        block_id: target_id,
                        offset,
                    }
                }
            })
    }

    fn select_all_blocks(&mut self, tx: &mut Tx) -> bool {
        let len = self.blocks.len();
        if len == 0 {
            return false;
        }
        let Some(first_id) = self.blocks.id_at(0) else {
            return false;
        };
        let last_idx = len - 1;
        let Some(last_id) = self.blocks.id_at(last_idx) else {
            return false;
        };
        let last_len = self
            .blocks
            .with_block(last_idx, self.focused_block, |b| {
                b.rich_edit().map_or(usize::MAX, |e| e.text.len())
            })
            .unwrap_or(usize::MAX);
        if len == 1 && self.blocks.is_rich_at(0) {
            self.focus_rich_block(first_id, None);
            if let Some(EditorBlock::Rich { edit, .. }) =
                self.blocks.materialize_by_id_mut(first_id)
            {
                edit.set_selection(0, last_len);
                edit.focused = true;
            }
            self.bump_block_rev(first_id);
            tx.focus(format!("rich-block-{first_id}"), false);
            return true;
        }
        self.clear_editor_focus();
        self.selection_drag = None;
        self.selection = Some(selection::PreviewSelection::Blocks(
            selection::MultiBlockSelection {
                anchor: selection::DocPoint {
                    block_id: first_id,
                    offset: 0,
                },
                focus: selection::DocPoint {
                    block_id: last_id,
                    offset: last_len,
                },
            },
        ));
        tx.blur();
        true
    }

    fn clear_layout_caches(&mut self) {
        self.block_rects.clear();
        self.rich_field_doc_rects.clear();
        self.table_cell_doc_rects.clear();
        self.block_doc_y.clear();
    }

    fn selection_block_span(&self, sel: selection::PreviewSelection) -> Option<(usize, usize)> {
        match sel {
            selection::PreviewSelection::Blocks(b) => {
                let ((start_idx, _), (end_idx, _)) = b.ordered(&self.blocks)?;
                Some((start_idx, end_idx + 1))
            }
            selection::PreviewSelection::TableCells(cell_sel) => {
                let idx = self.blocks.position_by_id(cell_sel.block_id)?;
                Some((idx, idx + 1))
            }
        }
    }

    fn delete_selection(&mut self, tx: &mut Tx) -> Option<(u64, usize)> {
        let sel = self.selection?;
        let (span_start, span_end) = self.selection_block_span(sel)?;
        let old_len = self.blocks.len();
        let tok = self.begin_splice_history(span_start, span_end);
        let target = self.delete_selection_inner(tx);
        let removed_span = span_end - span_start;
        let after_count = self.blocks.len() + removed_span - old_len;
        self.finish_splice_history(tok, span_start + after_count);
        target
    }

    fn delete_selection_inner(&mut self, tx: &mut Tx) -> Option<(u64, usize)> {
        let sel = self.selection.take()?;
        self.selection_drag = None;
        let block_sel = match sel {
            selection::PreviewSelection::Blocks(b) => b,
            selection::PreviewSelection::TableCells(cell_sel) => {
                let idx = self.blocks.position_by_id(cell_sel.block_id)?;
                let whole_table = self
                    .blocks
                    .with_block(idx, self.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => cell_sel.is_whole_table(table),
                        _ => false,
                    })
                    .unwrap_or(false);
                if whole_table {
                    selection::MultiBlockSelection {
                        anchor: selection::DocPoint {
                            block_id: cell_sel.block_id,
                            offset: 1,
                        },
                        focus: selection::DocPoint {
                            block_id: cell_sel.block_id,
                            offset: 1,
                        },
                    }
                } else {
                    let ((min_r, min_c), (max_r, max_c)) = cell_sel.bounds();
                    self.clear_editor_focus();
                    let focused = if let Some(EditorBlock::Table { table, .. }) =
                        self.blocks.materialize_by_id_mut(cell_sel.block_id)
                    {
                        for r in min_r..=max_r {
                            for c in min_c..=max_c {
                                if let Some(cell) = table.cell_mut(r, c) {
                                    *cell = table::new_cell_edit("", false);
                                }
                            }
                        }
                        table.focus_cell_at(cell_sel.block_id, min_r, min_c, 0);
                        true
                    } else {
                        false
                    };
                    if focused {
                        self.focused_block = Some(cell_sel.block_id);
                        self.bump_block_rev(cell_sel.block_id);
                        self.refresh_block_metadata();
                        self.mark_blocks_modified();
                        tx.focus(table::cell_key(cell_sel.block_id, min_r, min_c), false);
                    }
                    return None;
                }
            }
        };
        let ((start_idx, start_pt), (end_idx, end_pt)) = block_sel.ordered(&self.blocks)?;
        let mut focus_target: Option<(u64, usize)> = None;

        if start_idx == end_idx {
            if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_mut(start_idx) {
                let len = edit.text.len();
                let sa = edit.text.floor_char_boundary(start_pt.offset.min(len));
                let sb = edit.text.floor_char_boundary(end_pt.offset.min(len));
                if sa < sb {
                    let mut merged = selection::slice_rich_edit(edit, 0, sa);
                    let suffix = selection::slice_rich_edit(edit, sb, len);
                    let join_pos = merge_rich_edits(&mut merged, &suffix);
                    *edit = merged;
                    self.focus_rich_block(start_pt.block_id, Some(join_pos));
                    self.bump_block_rev(start_pt.block_id);
                    self.mark_blocks_modified();
                    tx.focus(format!("rich-block-{}", start_pt.block_id), false);
                    return Some((start_pt.block_id, join_pos));
                }
                self.focus_rich_block(start_pt.block_id, Some(sa));
                tx.focus(format!("rich-block-{}", start_pt.block_id), false);
                return Some((start_pt.block_id, sa));
            }
            if let Some(removed_id) = self.blocks.remove_block(start_idx) {
                self.cleanup_removed_block(removed_id);
            }
            if self.blocks.is_empty() {
                let id = self.alloc_block_id();
                self.blocks.insert_block(
                    0,
                    EditorBlock::Rich {
                        id,
                        kind: RichBlockKind::Paragraph,
                        edit: new_rich_edit("", Vec::new()),
                    },
                );
                self.focus_rich_block(id, Some(0));
                tx.focus(format!("rich-block-{id}"), false);
                focus_target = Some((id, 0));
            } else {
                self.clear_editor_focus();
                tx.blur();
            }
            self.clear_layout_caches();
            self.refresh_block_metadata();
            self.mark_blocks_modified();
            return focus_target;
        }

        let start_prefix = self
            .blocks
            .with_block(start_idx, self.focused_block, |b| {
                b.rich_edit().map(|edit| {
                    let sa = edit
                        .text
                        .floor_char_boundary(start_pt.offset.min(edit.text.len()));
                    (start_pt.block_id, selection::slice_rich_edit(edit, 0, sa))
                })
            })
            .flatten();
        let end_suffix = self
            .blocks
            .with_block(end_idx, self.focused_block, |b| {
                b.rich_edit().map(|edit| {
                    let sb = edit
                        .text
                        .floor_char_boundary(end_pt.offset.min(edit.text.len()));
                    (
                        end_pt.block_id,
                        selection::slice_rich_edit(edit, sb, edit.text.len()),
                    )
                })
            })
            .flatten();
        let remove_end = (start_prefix.is_some() && end_suffix.is_some())
            || (!self.blocks.is_rich_at(end_idx)
                && block_sel.covers_non_rich(&self.blocks, end_idx));
        let lo = if start_prefix.is_some() {
            start_idx + 1
        } else {
            start_idx
        };
        let hi = if remove_end { end_idx } else { end_idx - 1 };
        if lo <= hi {
            for i in (lo..=hi).rev() {
                if let Some(removed_id) = self.blocks.remove_block(i) {
                    self.cleanup_removed_block(removed_id);
                }
            }
        }

        if let Some((start_id, mut merged)) = start_prefix {
            let join_pos = if let Some((_, suffix)) = end_suffix {
                merge_rich_edits(&mut merged, &suffix)
            } else {
                merged.text.len()
            };
            if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_mut(start_idx) {
                *edit = merged;
            }
            self.focus_rich_block(start_id, Some(join_pos));
            self.bump_block_rev(start_id);
            tx.focus(format!("rich-block-{start_id}"), false);
            focus_target = Some((start_id, join_pos));
        } else if let Some((end_id, suffix)) = end_suffix {
            if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_by_id_mut(end_id)
            {
                *edit = suffix;
            }
            self.focus_rich_block(end_id, Some(0));
            self.bump_block_rev(end_id);
            tx.focus(format!("rich-block-{end_id}"), false);
            focus_target = Some((end_id, 0));
        } else if self.blocks.is_empty() {
            let id = self.alloc_block_id();
            self.blocks.insert_block(
                0,
                EditorBlock::Rich {
                    id,
                    kind: RichBlockKind::Paragraph,
                    edit: new_rich_edit("", Vec::new()),
                },
            );
            self.focus_rich_block(id, Some(0));
            tx.focus(format!("rich-block-{id}"), false);
            focus_target = Some((id, 0));
        } else {
            self.clear_editor_focus();
            tx.blur();
        }

        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        focus_target
    }

    fn replace_selection_with_text(&mut self, inserted: &str, tx: &mut Tx) -> bool {
        let Some(sel) = self.selection else {
            return false;
        };
        let Some((span_start, span_end)) = self.selection_block_span(sel) else {
            return false;
        };
        let old_len = self.blocks.len();
        let tok = self.begin_splice_history(span_start, span_end);
        let normalized = inserted.replace("\r\n", "\n").replace('\r', "\n");
        if let selection::PreviewSelection::TableCells(cell_sel) = sel {
            let whole = self
                .blocks
                .position_by_id(cell_sel.block_id)
                .and_then(|idx| {
                    self.blocks
                        .with_block(idx, self.focused_block, |b| match b {
                            EditorBlock::Table { table, .. } => cell_sel.is_whole_table(table),
                            _ => false,
                        })
                })
                .unwrap_or(false);
            if !whole {
                let ((min_r, min_c), _) = cell_sel.bounds();
                self.delete_selection_inner(tx);
                if !normalized.is_empty() {
                    if let Some(EditorBlock::Table { table, .. }) =
                        self.blocks.materialize_by_id_mut(cell_sel.block_id)
                        && let Some(cell) = table.cell_mut(min_r, min_c)
                    {
                        cell.set_caret(0);
                        cell.insert(&normalized.replace('\n', " "));
                        cell.focused = true;
                    }
                    self.bump_block_rev(cell_sel.block_id);
                    self.refresh_block_metadata();
                    self.mark_blocks_modified();
                    tx.focus(table::cell_key(cell_sel.block_id, min_r, min_c), false);
                }
                let removed_span = span_end - span_start;
                let after_count = self.blocks.len() + removed_span - old_len;
                self.finish_splice_history(tok, span_start + after_count);
                return true;
            }
        }
        let target = self.delete_selection_inner(tx);
        if normalized.is_empty() {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        }
        let Some((target_id, at)) = target else {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        };
        if !normalized.contains('\n') {
            if let Some(EditorBlock::Rich { edit, .. }) =
                self.blocks.materialize_by_id_mut(target_id)
            {
                let caret = edit.text.floor_char_boundary(at.min(edit.text.len()));
                edit.set_caret(caret);
                edit.insert(&normalized);
                edit.focused = true;
            }
            self.bump_block_rev(target_id);
            self.refresh_single_block_metadata(target_id);
            self.mark_blocks_modified();
            tx.focus(format!("rich-block-{target_id}"), false);
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        }
        let Some(idx) = self.blocks.position_by_id(target_id) else {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        };
        let Some((left, right)) = self
            .blocks
            .with_block(idx, self.focused_block, |b| {
                b.rich_edit().map(|e| split_rich_edit(e, at))
            })
            .flatten()
        else {
            let removed_span = span_end - span_start;
            let after_count = self.blocks.len() + removed_span - old_len;
            self.finish_splice_history(tok, span_start + after_count);
            return true;
        };
        let mut lines = normalized.split('\n').collect::<Vec<_>>();
        let first_line = lines.remove(0);
        let last_line = lines.pop().unwrap_or("");
        if let Some(EditorBlock::Rich { edit, .. }) = self.blocks.materialize_mut(idx) {
            let mut first = left;
            let first_len = first.text.len();
            first.set_caret(first_len);
            first.insert(first_line);
            *edit = first;
        }
        self.bump_block_rev(target_id);
        let mut insert_at = idx + 1;
        for mid_line in lines {
            let new_id = self.alloc_block_id();
            self.blocks.insert_block(
                insert_at,
                EditorBlock::Rich {
                    id: new_id,
                    kind: RichBlockKind::Paragraph,
                    edit: new_rich_edit(mid_line, Vec::new()),
                },
            );
            insert_at += 1;
        }
        let end_id = self.alloc_block_id();
        let mut end_edit = new_rich_edit(last_line, Vec::new());
        merge_rich_edits(&mut end_edit, &right);
        let end_pos = last_line.len();
        end_edit.set_caret(end_pos);
        self.blocks.insert_block(
            insert_at,
            EditorBlock::Rich {
                id: end_id,
                kind: RichBlockKind::Paragraph,
                edit: end_edit,
            },
        );
        self.focus_rich_block(end_id, Some(end_pos));
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        tx.focus(format!("rich-block-{end_id}"), false);
        let removed_span = span_end - span_start;
        let after_count = self.blocks.len() + removed_span - old_len;
        self.finish_splice_history(tok, span_start + after_count);
        true
    }

    fn extend_selection_vertical(&mut self, down: bool) -> bool {
        match self.selection {
            Some(selection::PreviewSelection::TableCells(mut cell_sel)) => {
                let Some(idx) = self.blocks.position_by_id(cell_sel.block_id) else {
                    return false;
                };
                let total_rows = self
                    .blocks
                    .with_block(idx, self.focused_block, |b| match b {
                        EditorBlock::Table { table, .. } => table.total_rows(),
                        _ => 0,
                    })
                    .unwrap_or(0);
                if down {
                    if cell_sel.focus.0 + 1 < total_rows {
                        cell_sel.focus.0 += 1;
                        self.selection = Some(selection::PreviewSelection::TableCells(cell_sel));
                        return true;
                    }
                    if idx + 1 < self.blocks.len()
                        && let Some(next_id) = self.blocks.id_at(idx + 1)
                    {
                        let next_off = self
                            .blocks
                            .with_block(idx + 1, self.focused_block, |b| {
                                b.rich_edit().map_or(1, |e| e.text.len())
                            })
                            .unwrap_or(1);
                        self.selection = Some(selection::PreviewSelection::Blocks(
                            selection::MultiBlockSelection {
                                anchor: selection::DocPoint {
                                    block_id: cell_sel.block_id,
                                    offset: 1,
                                },
                                focus: selection::DocPoint {
                                    block_id: next_id,
                                    offset: next_off,
                                },
                            },
                        ));
                    }
                    return true;
                }
                if cell_sel.focus.0 > 0 {
                    cell_sel.focus.0 -= 1;
                    self.selection = Some(selection::PreviewSelection::TableCells(cell_sel));
                    return true;
                }
                if idx > 0
                    && let Some(prev_id) = self.blocks.id_at(idx - 1)
                {
                    self.selection = Some(selection::PreviewSelection::Blocks(
                        selection::MultiBlockSelection {
                            anchor: selection::DocPoint {
                                block_id: cell_sel.block_id,
                                offset: 1,
                            },
                            focus: selection::DocPoint {
                                block_id: prev_id,
                                offset: 0,
                            },
                        },
                    ));
                }
                true
            }
            Some(selection::PreviewSelection::Blocks(mut sel)) => {
                let Some(cur_idx) = self.blocks.position_by_id(sel.focus.block_id) else {
                    return false;
                };
                let next_idx = if down {
                    if cur_idx + 1 >= self.blocks.len() {
                        return true;
                    }
                    cur_idx + 1
                } else {
                    if cur_idx == 0 {
                        return true;
                    }
                    cur_idx - 1
                };
                let Some(next_id) = self.blocks.id_at(next_idx) else {
                    return false;
                };
                let next_off = if down {
                    self.blocks
                        .with_block(next_idx, self.focused_block, |b| {
                            b.rich_edit().map_or(1, |e| e.text.len())
                        })
                        .unwrap_or(1)
                } else {
                    0
                };
                sel.focus = selection::DocPoint {
                    block_id: next_id,
                    offset: next_off,
                };
                self.selection = Some(selection::PreviewSelection::Blocks(sel));
                true
            }
            None => false,
        }
    }

    fn collapse_selection(&mut self, to_end: bool, tx: &mut Tx) -> bool {
        let Some(sel) = self.selection.take() else {
            return false;
        };
        self.selection_drag = None;
        match sel {
            selection::PreviewSelection::Blocks(b) => {
                if let Some(((start_idx, start_pt), (end_idx, end_pt))) = b.ordered(&self.blocks) {
                    let (idx, pt) = if to_end {
                        (end_idx, end_pt)
                    } else {
                        (start_idx, start_pt)
                    };
                    if self.blocks.is_rich_at(idx) {
                        self.focus_rich_block(pt.block_id, Some(pt.offset));
                        tx.focus(format!("rich-block-{}", pt.block_id), false);
                    }
                }
            }
            selection::PreviewSelection::TableCells(cell_sel) => {
                let ((min_r, min_c), (max_r, max_c)) = cell_sel.bounds();
                let (r, c) = if to_end {
                    (max_r, max_c)
                } else {
                    (min_r, min_c)
                };
                self.clear_editor_focus();
                let focused = if let Some(EditorBlock::Table { table, .. }) =
                    self.blocks.materialize_by_id_mut(cell_sel.block_id)
                {
                    let caret = if to_end {
                        table.cell(r, c).map_or(0, |e| e.text.len())
                    } else {
                        0
                    };
                    table.focus_cell_at(cell_sel.block_id, r, c, caret);
                    true
                } else {
                    false
                };
                if focused {
                    self.focused_block = Some(cell_sel.block_id);
                    self.bump_block_rev(cell_sel.block_id);
                    tx.focus(table::cell_key(cell_sel.block_id, r, c), false);
                }
            }
        }
        true
    }

    fn insert_paragraph_at_inner(&mut self, index: usize, tx: &mut Tx) {
        self.block_menu = None;
        self.block_drag = None;
        self.code_lang_picker = None;
        let id = self.alloc_block_id();
        let mut edit = new_rich_edit("", Vec::new());
        edit.focused = true;
        let pos = index.min(self.blocks.len());
        self.blocks.insert_block(
            pos,
            EditorBlock::Rich {
                id,
                kind: RichBlockKind::Paragraph,
                edit,
            },
        );
        self.focus_rich_block(id, Some(0));
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        tx.focus(format!("rich-block-{id}"), false);
    }

    fn insert_paragraph_at(&mut self, index: usize, tx: &mut Tx) {
        let pos = index.min(self.blocks.len());
        let tok = self.begin_splice_history(pos, pos);
        self.insert_paragraph_at_inner(pos, tx);
        self.finish_splice_history(tok, pos + 1);
    }

    fn append_new_block(&mut self, tx: &mut Tx) {
        self.block_menu = None;
        self.block_drag = None;
        if let Some(target_id) = self.blocks.last_empty_paragraph_id() {
            self.focus_rich_block(target_id, Some(0));
            tx.focus(format!("rich-block-{target_id}"), false);
            return;
        }
        let len = self.blocks.len();
        self.insert_paragraph_at(len, tx);
    }

    pub(crate) fn apply_slash_command(
        &mut self,
        block_id: u64,
        cmd: SlashCommand,
        lang: Language,
        tx: &mut Tx,
    ) {
        let Some(idx) = self.blocks.position_by_id(block_id) else {
            return;
        };
        let tok = self.begin_splice_history(idx, idx + 1);
        self.slash_dismissed_block = None;
        self.slash_selected = 0;
        self.selection = None;
        self.selection_drag = None;

        match cmd {
            SlashCommand::CodeBlock => {
                let code_id = self.alloc_block_id();
                let mut edit = TextEdit::new("");
                edit.focused = true;
                self.blocks.replace_block(
                    idx,
                    EditorBlock::Code {
                        id: code_id,
                        language: None,
                        fence: FenceKind::Fenced {
                            marker: '`',
                            len: 3,
                            info: String::new(),
                            indent: String::new(),
                        },
                        edit,
                    },
                );
                self.focused_block = Some(code_id);
                self.active_code_block = Some(code_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(format!("code-editor-{code_id}/input"), false);
            }
            SlashCommand::Mermaid => {
                let code_id = self.alloc_block_id();
                let mut edit = TextEdit::new(mermaid::DEFAULT_MERMAID_TEMPLATE);
                let len = edit.text.len();
                edit.set_caret(len);
                edit.focused = true;
                self.blocks.replace_block(
                    idx,
                    EditorBlock::Code {
                        id: code_id,
                        language: Some("mermaid".to_owned()),
                        fence: FenceKind::Fenced {
                            marker: '`',
                            len: 3,
                            info: "mermaid".to_owned(),
                            indent: String::new(),
                        },
                        edit,
                    },
                );
                self.focused_block = Some(code_id);
                self.active_code_block = Some(code_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(format!("code-editor-{code_id}/input"), false);
            }
            SlashCommand::Rule => {
                let rule_id = self.alloc_block_id();
                self.blocks
                    .replace_block(idx, EditorBlock::Rule { id: rule_id });
                self.insert_paragraph_at_inner(idx + 1, tx);
                self.finish_splice_history(tok, idx + 2);
            }
            SlashCommand::Table => {
                let table_id = self.alloc_block_id();
                self.blocks.replace_block(
                    idx,
                    EditorBlock::Table {
                        id: table_id,
                        table: Box::new(TableEditState::default_new(lang)),
                    },
                );
                self.focused_block = Some(table_id);
                self.active_code_block = None;
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(table::cell_key(table_id, 0, 0), false);
            }
            _ => {
                let target_kind = match cmd {
                    SlashCommand::Heading1 => RichBlockKind::Heading(1),
                    SlashCommand::Heading2 => RichBlockKind::Heading(2),
                    SlashCommand::Heading3 => RichBlockKind::Heading(3),
                    SlashCommand::Paragraph => RichBlockKind::Paragraph,
                    SlashCommand::BulletList => RichBlockKind::Bullet {
                        level: 0,
                        heading: None,
                    },
                    SlashCommand::OrderedList => RichBlockKind::Numbered {
                        level: 0,
                        heading: None,
                    },
                    SlashCommand::TaskList => RichBlockKind::Task {
                        level: 0,
                        checked: false,
                    },
                    SlashCommand::Quote => RichBlockKind::Quote { heading: None },
                    SlashCommand::CodeBlock
                    | SlashCommand::Mermaid
                    | SlashCommand::Table
                    | SlashCommand::Rule => unreachable!(),
                };
                if let Some(EditorBlock::Rich { kind, edit, .. }) = self.blocks.materialize_mut(idx)
                {
                    *kind = target_kind;
                    *edit = new_rich_edit("", Vec::new());
                    edit.focused = true;
                }
                self.focus_rich_block(block_id, Some(0));
                self.bump_block_rev(block_id);
                self.refresh_block_metadata();
                self.mark_blocks_modified();
                self.finish_splice_history(tok, idx + 1);
                tx.focus(format!("rich-block-{block_id}"), false);
            }
        }
    }

    pub(crate) fn open_link_popover(
        &mut self,
        block_id: u64,
        table_cell: Option<(usize, usize)>,
        tx: &mut Tx,
    ) {
        let Some(edit) = rich_target_edit_mut(&mut self.blocks, block_id, table_cell) else {
            return;
        };
        let Some(range) = selection_range(edit) else {
            return;
        };
        let existing = edit.active_link().unwrap_or("").to_owned();
        let mut url_edit = TextEdit::new(existing);
        url_edit.set_selection(0, url_edit.text.len());
        url_edit.focused = true;
        self.format_block_picker = false;
        self.link_popover = Some(LinkPopoverState {
            block_id,
            table_cell,
            range,
            url_edit,
        });
        tx.focus("link-url-input", true);
    }

    pub(crate) fn apply_link_popover(&mut self, tx: &mut Tx) {
        let Some(lp) = self.link_popover.take() else {
            return;
        };
        let snap = self.snapshot_block_for_history(lp.block_id);
        let url = lp.url_edit.text.trim().to_owned();
        if let Some(edit) = rich_target_edit_mut(&mut self.blocks, lp.block_id, lp.table_cell) {
            let lo = lp.range.start.min(edit.text.len());
            let hi = lp.range.end.min(edit.text.len());
            edit.set_selection(lo, hi);
            if url.is_empty() {
                edit.set_link(None);
            } else {
                edit.set_link(Some(&url));
            }
            edit.set_caret(hi);
            edit.focused = true;
        }
        self.bump_block_rev(lp.block_id);
        self.refresh_single_block_metadata(lp.block_id);
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        let key = match lp.table_cell {
            Some((r, c)) => table::cell_key(lp.block_id, r, c),
            None => format!("rich-block-{}", lp.block_id),
        };
        tx.focus(key, false);
    }

    pub(crate) fn remove_link_popover(&mut self, tx: &mut Tx) {
        let Some(lp) = self.link_popover.take() else {
            return;
        };
        let snap = self.snapshot_block_for_history(lp.block_id);
        if let Some(edit) = rich_target_edit_mut(&mut self.blocks, lp.block_id, lp.table_cell) {
            let lo = lp.range.start.min(edit.text.len());
            let hi = lp.range.end.min(edit.text.len());
            edit.set_selection(lo, hi);
            edit.set_link(None);
            edit.set_caret(hi);
            edit.focused = true;
        }
        self.bump_block_rev(lp.block_id);
        self.refresh_single_block_metadata(lp.block_id);
        self.mark_blocks_modified();
        self.record_block_history(snap, false);
        let key = match lp.table_cell {
            Some((r, c)) => table::cell_key(lp.block_id, r, c),
            None => format!("rich-block-{}", lp.block_id),
        };
        tx.focus(key, false);
    }

    pub(crate) fn move_block_slot(&mut self, from: usize, target_slot: usize) -> bool {
        let len = self.blocks.len();
        if from >= len || target_slot > len || target_slot == from || target_slot == from + 1 {
            return false;
        }
        let dest = if target_slot > from {
            target_slot - 1
        } else {
            target_slot
        };
        let before_rev = self.edit_rev;
        let before_focus = self.current_focus_anchor();
        self.blocks.move_block(from, dest);
        self.selection = None;
        self.selection_drag = None;
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        self.pending_edit_snapshot = None;
        self.history.push(history::HistoryEntry {
            before_rev,
            after_rev: self.edit_rev,
            op: history::HistoryOp::MoveBlock { from, to: dest },
            before_focus,
            after_focus: self.current_focus_anchor(),
            coalesce_key: None,
            timestamp_ms: now_ms(),
        });
        true
    }

    pub(crate) fn duplicate_editor_block(&mut self, index: usize) -> bool {
        if index >= self.blocks.len() {
            return false;
        }
        let tok = self.begin_splice_history(index + 1, index + 1);
        let new_id = self.alloc_block_id();
        if !self.blocks.duplicate_block(index, new_id) {
            return false;
        }
        self.selection = None;
        self.selection_drag = None;
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        self.finish_splice_history(tok, index + 2);
        true
    }

    pub(crate) fn delete_editor_block(&mut self, index: usize) -> bool {
        let tok = self.begin_splice_history(index, index + 1);
        let Some(removed_id) = self.blocks.remove_block(index) else {
            return false;
        };
        self.selection = None;
        self.selection_drag = None;
        self.cleanup_removed_block(removed_id);
        self.clear_layout_caches();
        self.refresh_block_metadata();
        self.mark_blocks_modified();
        self.finish_splice_history(tok, index);
        true
    }

    fn blank() -> Self {
        Self::new(String::new(), DocumentOrigin::Untitled)
    }

    fn file(contents: String, path: PathBuf) -> Self {
        Self::new(contents, DocumentOrigin::File(path))
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        match &self.origin {
            DocumentOrigin::File(path) => Some(path.as_path()),
            DocumentOrigin::Untitled => None,
        }
    }

    fn title(&self, lang: Language) -> String {
        match &self.origin {
            DocumentOrigin::Untitled => strings(lang).untitled_doc.to_owned(),
            DocumentOrigin::File(path) => file_name(path),
        }
    }
}

enum TabContent {
    Empty,
    Document(Box<OpenDocument>),
}

struct Tab {
    id: u64,
    content: TabContent,
}

impl Tab {
    fn empty(id: u64) -> Self {
        Self {
            id,
            content: TabContent::Empty,
        }
    }

    fn document(id: u64, doc: OpenDocument) -> Self {
        Self {
            id,
            content: TabContent::Document(Box::new(doc)),
        }
    }

    fn key_id(&self) -> String {
        self.id.to_string()
    }

    fn title(&self, lang: Language) -> String {
        match &self.content {
            TabContent::Empty => strings(lang).new_tab.to_owned(),
            TabContent::Document(doc) => doc.title(lang),
        }
    }

    fn is_empty(&self) -> bool {
        matches!(self.content, TabContent::Empty)
    }

    fn as_document(&self) -> Option<&OpenDocument> {
        match &self.content {
            TabContent::Empty => None,
            TabContent::Document(doc) => Some(doc),
        }
    }

    fn as_document_mut(&mut self) -> Option<&mut OpenDocument> {
        match &mut self.content {
            TabContent::Empty => None,
            TabContent::Document(doc) => Some(doc),
        }
    }
}

#[derive(Clone, Debug)]
struct TabContextMenuState {
    tab_id: u64,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug)]
struct OutlineDragState {
    start_width: f32,
}

fn clamp_outline_width(width: f32, body_w: f32) -> f32 {
    let max_w = (body_w - OUTLINE_DIVIDER_WIDTH - OUTLINE_MIN_CONTENT_WIDTH)
        .clamp(OUTLINE_MIN_WIDTH, OUTLINE_MAX_WIDTH);
    width.round().clamp(OUTLINE_MIN_WIDTH, max_w)
}

fn outline_surface_bg(k: &Kit) -> Color {
    if k.dark {
        rune::oklch(0.215, 0.004, 265.0)
    } else {
        rune::oklch(0.985, 0.0, 0.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnsavedConfirmAction {
    CloseTab(u64),
    CloseOtherTabs(u64),
    CloseTabsToLeft(u64),
    CloseTabsToRight(u64),
    CloseWindow,
    QuitApp,
}

pub(crate) struct State {
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: u64,
    tab_drag: TabDragState,
    tab_context_menu: Option<TabContextMenuState>,
    outline_width: f32,
    outline_drag: Option<OutlineDragState>,
    outline_minimap_open: bool,
    recent: Vec<PathBuf>,
    config_path: Option<PathBuf>,
    window_size: Option<(f32, f32)>,
    window_maximized: bool,
    window_config_save_at: Option<f64>,
    pub(crate) last_seen_version: Option<String>,
    pub(crate) pending_changelog: Option<updater::PendingChangelog>,
    unsaved_confirm: Option<UnsavedConfirmAction>,
    pending_after_save: Option<UnsavedConfirmAction>,
    pub(crate) appearance: AppearanceSettings,
    pub(crate) settings: Option<SettingsDialogState>,
    pub(crate) default_editor_backend: Arc<dyn default_editor::DefaultEditorBackend>,
    pub(crate) updater: updater::UpdaterState,
    drag_over: bool,
    error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            tabs: vec![Tab::empty(1)],
            active: 0,
            next_tab_id: 2,
            tab_drag: TabDragState::default(),
            tab_context_menu: None,
            outline_width: OUTLINE_PANEL_WIDTH,
            outline_drag: None,
            outline_minimap_open: false,
            recent: Vec::new(),
            config_path: None,
            window_size: None,
            window_maximized: false,
            window_config_save_at: None,
            last_seen_version: None,
            pending_changelog: None,
            unsaved_confirm: None,
            pending_after_save: None,
            appearance: AppearanceSettings::default(),
            settings: None,
            default_editor_backend: Arc::new(default_editor::NoopDefaultEditorBackend),
            updater: updater::UpdaterState::default(),
            drag_over: false,
            error: None,
        }
    }
}

impl State {
    fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    fn active_tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub(crate) fn active_document(&self) -> Option<&OpenDocument> {
        self.active_tab().as_document()
    }

    pub(crate) fn active_document_mut(&mut self) -> Option<&mut OpenDocument> {
        self.tabs[self.active].as_document_mut()
    }

    pub(crate) fn has_unsaved_documents(&self) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.as_document().is_some_and(OpenDocument::is_dirty))
    }

    pub(crate) fn persist_config(&self) {
        let Some(path) = &self.config_path else {
            return;
        };
        let cfg = settings::PersistedConfig {
            theme: self.appearance.theme,
            language: self.appearance.language,
            base_font: self.appearance.base_font.clone(),
            code_font: self.appearance.code_font.clone(),
            outline_width: self.outline_width,
            window_width: self.window_size.map(|(w, _)| w),
            window_height: self.window_size.map(|(_, h)| h),
            window_maximized: self.window_maximized,
            last_seen_version: self.last_seen_version.clone(),
            pending_changelog: self.pending_changelog.clone(),
            recent: self.recent.clone(),
        };
        let _ = settings::save_config_to(path, &cfg);
    }

    fn apply_loaded_config(
        &mut self,
        path: PathBuf,
        cfg: Option<settings::PersistedConfig>,
        tx: Option<&mut Tx>,
    ) {
        self.config_path = Some(path);
        self.window_config_save_at = None;
        let Some(cfg) = cfg else {
            return;
        };
        self.appearance.theme = cfg.theme;
        self.appearance.language = cfg.language;
        self.appearance.base_font = cfg.base_font;
        self.appearance.code_font = cfg.code_font;
        if cfg.outline_width.is_finite() {
            self.outline_width = cfg
                .outline_width
                .clamp(OUTLINE_MIN_WIDTH, OUTLINE_MAX_WIDTH);
        }
        self.window_size = sanitize_window_size(cfg.window_width, cfg.window_height);
        self.window_maximized = cfg.window_maximized;
        self.last_seen_version = cfg.last_seen_version;
        self.pending_changelog = cfg.pending_changelog;
        self.recent = cfg.recent;
        self.recent.truncate(MAX_RECENT_FILES);
        if let Some(tx) = tx {
            settings::apply_fonts(&self.appearance, tx);
        }
    }

    fn consume_startup_changelog(
        &mut self,
        current_version: &str,
    ) -> updater::StartupChangelogAction {
        let had_pending = self.pending_changelog.is_some();
        let pending = self.pending_changelog.take();
        let action = updater::resolve_startup_changelog(
            current_version,
            self.last_seen_version.as_deref(),
            pending,
        );
        if self.last_seen_version.as_deref() != Some(current_version) || had_pending {
            self.last_seen_version = Some(current_version.to_owned());
            self.pending_changelog = None;
            self.persist_config();
        }
        action
    }

    #[cfg(test)]
    fn load_config(&mut self, path: PathBuf, tx: Option<&mut Tx>) {
        let cfg = settings::load_config_from(&path);
        self.apply_loaded_config(path, cfg, tx);
    }

    fn schedule_window_config_save(&mut self, tx: &mut Tx) {
        if self.config_path.is_none() {
            return;
        }
        let due = tx.clock() + WINDOW_CONFIG_SAVE_DEBOUNCE_SECS;
        self.window_config_save_at = Some(due);
        tx.wake_at(due);
    }

    fn poll_window_config_save(&mut self, now: f64) {
        if self.window_config_save_at.is_some_and(|due| now >= due) {
            self.window_config_save_at = None;
            self.persist_config();
        }
    }

    fn update_window_bounds(
        &mut self,
        restored_size: Option<(f32, f32)>,
        maximized: bool,
        tx: &mut Tx,
    ) {
        let mut should_save = false;
        if self.window_maximized != maximized {
            self.window_maximized = maximized;
            should_save = true;
        }
        if let Some(size) = restored_size
            && self.window_size != Some(size)
        {
            let first_default_sync = self.window_size.is_none() && size == DEFAULT_WINDOW_SIZE;
            self.window_size = Some(size);
            if !first_default_sync {
                should_save = true;
            }
        }
        if should_save {
            self.schedule_window_config_save(tx);
        }
    }

    fn record_window_placement(&mut self, placement: WindowPlacement, tx: &mut Tx) {
        if placement.minimized || placement.full_screen {
            return;
        }
        let restored_size = if placement.maximized {
            placement
                .restore
                .and_then(|(_, size)| logical_window_size(size, placement.scale))
        } else {
            logical_window_size(placement.content_size, placement.scale)
        };
        self.update_window_bounds(restored_size, placement.maximized, tx);
    }

    #[cfg(any(test, all(unix, not(target_os = "macos"))))]
    fn record_window_geometry_sample(
        &mut self,
        physical_size: (u32, u32),
        scale: f64,
        maximized: bool,
        full_screen: bool,
        tx: &mut Tx,
    ) {
        if full_screen || physical_size.0 == 0 || physical_size.1 == 0 {
            return;
        }
        let restored_size = if maximized {
            None
        } else {
            logical_window_size(physical_size, scale)
        };
        self.update_window_bounds(restored_size, maximized, tx);
    }

    fn commit_active_document_block(&mut self) {
        if let Some(doc) = self.active_document_mut() {
            doc.clear_editor_focus();
        }
    }

    pub(crate) fn open_settings(&mut self) {
        self.commit_active_document_block();
        let status = self.default_editor_backend.status();
        self.settings = Some(SettingsDialogState {
            default_editor: settings::DefaultEditorUiState {
                status,
                feedback: None,
            },
            ..SettingsDialogState::default()
        });
    }

    pub(crate) fn refresh_default_editor_status(&mut self) {
        let Some(dialog) = &mut self.settings else {
            return;
        };
        let status = self.default_editor_backend.status();
        dialog.default_editor.status = status;
        if status == default_editor::DefaultEditorStatus::Default {
            dialog.default_editor.feedback = None;
        }
    }

    pub(crate) fn set_as_default_md_editor(&mut self) {
        let outcome = self.default_editor_backend.set_as_default();
        let refreshed_status = match &outcome {
            Ok(default_editor::SetDefaultOutcome::SetImmediately) => {
                Some(default_editor::DefaultEditorStatus::Default)
            }
            Ok(default_editor::SetDefaultOutcome::Unsupported) => {
                Some(default_editor::DefaultEditorStatus::Unsupported)
            }
            Ok(default_editor::SetDefaultOutcome::OpenedSystemSettings) | Err(_) => {
                Some(self.default_editor_backend.status())
            }
        };
        let Some(dialog) = &mut self.settings else {
            return;
        };
        if let Some(status) = refreshed_status {
            dialog.default_editor.status = status;
        }
        dialog.default_editor.feedback = match outcome {
            Ok(default_editor::SetDefaultOutcome::SetImmediately)
            | Ok(default_editor::SetDefaultOutcome::Unsupported) => None,
            Ok(default_editor::SetDefaultOutcome::OpenedSystemSettings) => {
                if dialog.default_editor.status == default_editor::DefaultEditorStatus::Default {
                    None
                } else {
                    Some(settings::DefaultEditorFeedback::OpenedSystemSettings)
                }
            }
            Err(err) => Some(settings::DefaultEditorFeedback::Failed(err)),
        };
    }

    fn reset_to_empty(&mut self) {
        self.tabs = vec![Tab::empty(1)];
        self.active = 0;
        self.next_tab_id = 2;
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        self.error = None;
    }

    fn new_empty_tab(&mut self) {
        self.commit_active_document_block();
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        let id = self.alloc_tab_id();
        self.tabs.push(Tab::empty(id));
        self.active = self.tabs.len() - 1;
        self.error = None;
    }

    fn select_tab_by_id(&mut self, id: &str) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        if let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) {
            self.commit_active_document_block();
            self.active = idx;
            self.error = None;
        }
    }

    fn close_tab_by_id(&mut self, id: &str) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if self.tabs.len() > 1 {
            self.tabs.remove(idx);
            if idx < self.active {
                self.active -= 1;
            } else if self.active >= self.tabs.len() {
                self.active = self.tabs.len() - 1;
            }
            self.error = None;
        } else if !self.tabs[0].is_empty() {
            self.tabs[0].content = TabContent::Empty;
            self.active = 0;
            self.error = None;
        }
    }

    fn close_other_tabs(&mut self, id: &str) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if self.tabs.len() <= 1 {
            return;
        }
        if self.active != idx {
            self.commit_active_document_block();
        }
        let keep = self.tabs.remove(idx);
        self.tabs.clear();
        self.tabs.push(keep);
        self.active = 0;
        self.error = None;
    }

    fn close_tabs_to_left(&mut self, id: &str) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if idx == 0 {
            return;
        }
        if self.active < idx {
            self.commit_active_document_block();
        }
        self.tabs.drain(0..idx);
        self.active = self.active.saturating_sub(idx);
        self.error = None;
    }

    fn close_tabs_to_right(&mut self, id: &str) {
        self.tab_context_menu = None;
        let Some(idx) = self.tabs.iter().position(|t| t.key_id() == id) else {
            return;
        };
        if idx + 1 >= self.tabs.len() {
            return;
        }
        if self.active > idx {
            self.commit_active_document_block();
        }
        self.tabs.truncate(idx + 1);
        self.active = self.active.min(idx);
        self.error = None;
    }

    fn affected_tab_ids(&self, action: UnsavedConfirmAction) -> Vec<u64> {
        match action {
            UnsavedConfirmAction::CloseTab(id) => {
                if self.tabs.len() == 1 && self.tabs[0].is_empty() {
                    Vec::new()
                } else {
                    self.tabs
                        .iter()
                        .find(|t| t.id == id)
                        .map(|t| vec![t.id])
                        .unwrap_or_default()
                }
            }
            UnsavedConfirmAction::CloseOtherTabs(id) => {
                if self.tabs.iter().any(|t| t.id == id) {
                    self.tabs
                        .iter()
                        .filter(|t| t.id != id)
                        .map(|t| t.id)
                        .collect()
                } else {
                    Vec::new()
                }
            }
            UnsavedConfirmAction::CloseTabsToLeft(id) => {
                if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
                    self.tabs[..idx].iter().map(|t| t.id).collect()
                } else {
                    Vec::new()
                }
            }
            UnsavedConfirmAction::CloseTabsToRight(id) => {
                if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
                    self.tabs[idx + 1..].iter().map(|t| t.id).collect()
                } else {
                    Vec::new()
                }
            }
            UnsavedConfirmAction::CloseWindow | UnsavedConfirmAction::QuitApp => {
                self.tabs.iter().map(|t| t.id).collect()
            }
        }
    }

    fn poll_dirty_reconciles(&mut self, now: f64, tx: &mut Tx) {
        for tab in &mut self.tabs {
            let Some(doc) = tab.as_document_mut() else {
                continue;
            };
            if !doc.dirty_reconcile_pending {
                continue;
            }
            match doc.dirty_reconcile_at {
                None => {
                    let due = now + DIRTY_RECONCILE_DEBOUNCE_SECS;
                    doc.dirty_reconcile_at = Some(due);
                    tx.wake_at(due);
                }
                Some(due) if now >= due => {
                    doc.reconcile_dirty_flag();
                }
                Some(_) => {}
            }
        }
    }

    pub(crate) fn reconcile_all_dirty_flags(&mut self) {
        for tab in &mut self.tabs {
            if let Some(doc) = tab.as_document_mut()
                && doc.dirty_reconcile_pending
            {
                doc.reconcile_dirty_flag();
            }
        }
    }

    fn dirty_tabs_for(&self, action: UnsavedConfirmAction) -> Vec<u64> {
        let affected = self.affected_tab_ids(action);
        self.tabs
            .iter()
            .filter(|t| {
                affected.contains(&t.id) && t.as_document().is_some_and(OpenDocument::is_dirty)
            })
            .map(|t| t.id)
            .collect()
    }

    fn request_close_tab_by_id(&mut self, id: &str) {
        self.reconcile_all_dirty_flags();
        let Some(tab) = self.tabs.iter().find(|t| t.key_id() == id) else {
            return;
        };
        let action = UnsavedConfirmAction::CloseTab(tab.id);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_tab_by_id(id);
        } else {
            self.tab_context_menu = None;
            self.settings = None;
            self.unsaved_confirm = Some(action);
        }
    }

    fn request_close_other_tabs(&mut self, id: &str) {
        self.reconcile_all_dirty_flags();
        let Some(tab) = self.tabs.iter().find(|t| t.key_id() == id) else {
            return;
        };
        let action = UnsavedConfirmAction::CloseOtherTabs(tab.id);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_other_tabs(id);
        } else {
            self.tab_context_menu = None;
            self.settings = None;
            self.unsaved_confirm = Some(action);
        }
    }

    fn request_close_tabs_to_left(&mut self, id: &str) {
        self.reconcile_all_dirty_flags();
        let Some(tab) = self.tabs.iter().find(|t| t.key_id() == id) else {
            return;
        };
        let action = UnsavedConfirmAction::CloseTabsToLeft(tab.id);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_tabs_to_left(id);
        } else {
            self.tab_context_menu = None;
            self.settings = None;
            self.unsaved_confirm = Some(action);
        }
    }

    fn request_close_tabs_to_right(&mut self, id: &str) {
        self.reconcile_all_dirty_flags();
        let Some(tab) = self.tabs.iter().find(|t| t.key_id() == id) else {
            return;
        };
        let action = UnsavedConfirmAction::CloseTabsToRight(tab.id);
        if self.dirty_tabs_for(action).is_empty() {
            self.close_tabs_to_right(id);
        } else {
            self.tab_context_menu = None;
            self.settings = None;
            self.unsaved_confirm = Some(action);
        }
    }

    fn request_close_active_tab(&mut self) -> bool {
        if self.tabs.len() == 1 && self.tabs[0].is_empty() {
            return false;
        }
        let id = self.active_tab().key_id();
        self.request_close_tab_by_id(&id);
        true
    }

    fn reorder_tab(&mut self, reorder: TabReorder) {
        self.tab_context_menu = None;
        let len = self.tabs.len();
        if reorder.from >= len || reorder.to >= len || reorder.from == reorder.to {
            return;
        }
        let active_id = self.active_tab().id;
        let tab = self.tabs.remove(reorder.from);
        self.tabs.insert(reorder.to, tab);
        if let Some(idx) = self.tabs.iter().position(|t| t.id == active_id) {
            self.active = idx;
        }
    }

    fn cycle_tab(&mut self, delta: isize) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        let len = self.tabs.len();
        if len <= 1 {
            return;
        }
        self.commit_active_document_block();
        self.active = (self.active as isize + delta).rem_euclid(len as isize) as usize;
        self.error = None;
    }

    fn open_document_in_tab(&mut self, doc: OpenDocument) {
        self.tab_context_menu = None;
        self.outline_drag = None;
        self.outline_minimap_open = false;
        if let DocumentOrigin::File(ref path) = doc.origin
            && let Some(idx) = self.tabs.iter().position(|t| {
                matches!(
                    &t.content,
                    TabContent::Document(d) if matches!(&d.origin, DocumentOrigin::File(p) if p == path)
                )
            })
        {
            self.commit_active_document_block();
            if let TabContent::Document(existing) = &mut self.tabs[idx].content
                && !existing.is_dirty()
            {
                **existing = doc;
            }
            self.active = idx;
            return;
        }
        self.commit_active_document_block();
        if self.active_tab().is_empty() {
            self.tabs[self.active].content = TabContent::Document(Box::new(doc));
        } else {
            let id = self.alloc_tab_id();
            self.tabs.push(Tab::document(id, doc));
            self.active = self.tabs.len() - 1;
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn parent_name(path: &Path) -> Option<String> {
    path.parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn record_recent(recent: &mut Vec<PathBuf>, path: PathBuf) {
    recent.retain(|p| p != &path);
    recent.insert(0, path);
    recent.truncate(MAX_RECENT_FILES);
}

fn load_file(s: &mut State, path: &Path) {
    s.outline_drag = None;
    s.outline_minimap_open = false;
    match std::fs::read_to_string(path) {
        Ok(contents) => {
            let path_buf = path.to_path_buf();
            s.open_document_in_tab(OpenDocument::file(contents, path_buf.clone()));
            record_recent(&mut s.recent, path_buf);
            s.persist_config();
            s.error = None;
        }
        Err(e) => {
            s.error = Some(error_read_file(s.appearance.language, &file_name(path), &e));
        }
    }
}

fn open_initial_paths(s: &mut State, paths: &[PathBuf]) {
    for path in paths {
        let s_str = path.to_string_lossy();
        if s_str.starts_with('-') && !path.exists() {
            continue;
        }
        load_file(s, path);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn fnv1a(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
fn parse_headings(source: &str) -> Vec<ParsedHeading> {
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut found = Vec::new();
    let mut container_depth = 0usize;
    let mut current: Option<ParsedHeading> = None;

    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) if container_depth == 0 => {
                let offset = source[..range.start].rfind('\n').map_or(0, |i| i + 1);
                current = Some(ParsedHeading {
                    level: level as usize,
                    text: String::new(),
                    offset,
                });
            }
            Event::Start(Tag::BlockQuote(_) | Tag::List(_) | Tag::Item) => container_depth += 1,
            Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item) => {
                container_depth -= 1;
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(heading) = current.take()
                    && !heading.text.trim().is_empty()
                {
                    found.push(heading);
                }
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some(heading) = &mut current {
                    heading.text.push_str(&text);
                }
            }
            Event::SoftBreak => {
                if let Some(heading) = &mut current
                    && !heading.text.is_empty()
                {
                    heading.text.push(' ');
                }
            }
            Event::HardBreak => {
                if let Some(heading) = &mut current {
                    heading.text.push('\n');
                }
            }
            _ => {}
        }
    }

    found
}

#[cfg(test)]
fn headings(source: &str) -> Vec<Heading> {
    let mut occurrences: HashMap<(usize, u64), usize> = HashMap::new();
    parse_headings(source)
        .into_iter()
        .map(|parsed| {
            let ParsedHeading {
                level,
                text,
                offset,
            } = parsed;
            let digest = fnv1a(&text);
            let occurrence = occurrences.entry((level, digest)).or_insert(0);
            let key = format!("h{level}-{digest:016x}-{occurrence}");
            *occurrence += 1;
            Heading {
                level,
                text,
                offset,
                key,
                block_id: 0,
                block_index: 0,
            }
        })
        .collect()
}

fn open_dialog_result(s: &mut State, result: FileDialogResult) {
    match result {
        Ok(Some(path)) => load_file(s, &path),
        Ok(None) => {}
        Err(e) => s.error = Some(error_open_dialog(s.appearance.language, &e)),
    }
}

fn request_open_file(s: &mut State, tx: &mut Tx) {
    s.error = None;
    let t = strings(s.appearance.language);
    let options = FileDialogOptions {
        title: t.open_markdown_title.into(),
        filters: vec![
            (
                "Markdown".into(),
                vec!["md".into(), "markdown".into(), "mdx".into()],
            ),
            (t.all_files_filter.into(), vec!["*".into()]),
        ],
        ..Default::default()
    };
    tx.open_file(options, |s: &mut State, result, _| {
        open_dialog_result(s, result);
    });
}

fn open_blank_document(s: &mut State) {
    s.open_document_in_tab(OpenDocument::blank());
    s.error = None;
}

fn write_document_to_path_for_tab(s: &mut State, tab_id: u64, path: PathBuf) -> bool {
    static NEXT_SAVE_TMP: AtomicU64 = AtomicU64::new(1);
    let Some(tab_idx) = s.tabs.iter().position(|t| t.id == tab_id) else {
        return false;
    };
    if s.tabs[tab_idx].as_document().is_none() {
        return false;
    }

    let target_path = if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
    {
        std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone())
    } else {
        path.clone()
    };

    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let seq = NEXT_SAVE_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".mdx-save-{}-{seq}.tmp", std::process::id()));

    let write_res: std::io::Result<ContentFingerprint> = (|| {
        let Some(doc) = s.tabs[tab_idx].as_document() else {
            return Err(std::io::Error::other("no target document"));
        };
        let file = File::create(&tmp_path)?;
        let mut writer = HashingIoWriter::new(BufWriter::new(file));
        match doc.mode {
            DocumentMode::Source => {
                writer = write_io_str_with_ending(writer, &doc.edit.text, doc.line_ending)?;
            }
            DocumentMode::Preview => {
                writer = doc
                    .blocks
                    .write_markdown_io_with_ending(writer, doc.line_ending)?;
            }
        }
        writer.flush()?;
        let (buf, fp) = writer.into_parts();
        let file = buf
            .into_inner()
            .map_err(std::io::IntoInnerError::into_error)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        if let Ok(meta) = std::fs::metadata(&target_path) {
            let _ = std::fs::set_permissions(&tmp_path, meta.permissions());
        }
        std::fs::rename(&tmp_path, &target_path)?;
        Ok(fp)
    })();

    match write_res {
        Ok(fp) => {
            if let Some(doc) = s.tabs[tab_idx].as_document_mut() {
                doc.saved_fingerprint = fp;
                doc.saved_rev = Some(doc.edit_rev);
                doc.origin = DocumentOrigin::File(path.clone());
                doc.cached_dirty = false;
                doc.dirty_reconcile_pending = false;
                doc.dirty_reconcile_at = None;
            }
            let active_id = s.tabs[s.active].id;
            let mut i = 0usize;
            while i < s.tabs.len() {
                let duplicate = s.tabs[i].id != tab_id
                    && s.tabs[i]
                        .as_document()
                        .and_then(OpenDocument::path)
                        .is_some_and(|p| p == path.as_path());
                if duplicate {
                    s.tabs.remove(i);
                } else {
                    i += 1;
                }
            }
            s.active = s
                .tabs
                .iter()
                .position(|t| t.id == active_id)
                .or_else(|| s.tabs.iter().position(|t| t.id == tab_id))
                .unwrap_or(0);
            record_recent(&mut s.recent, path);
            s.persist_config();
            s.error = None;
            true
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            s.error = Some(error_save_file(
                s.appearance.language,
                &file_name(&path),
                &e,
            ));
            false
        }
    }
}

#[cfg(test)]
fn write_document_to_path(s: &mut State, path: PathBuf) {
    let tab_id = s.active_tab().id;
    write_document_to_path_for_tab(s, tab_id, path);
}

fn save_dialog_result_for_tab(s: &mut State, tab_id: u64, result: FileDialogResult, tx: &mut Tx) {
    match result {
        Ok(Some(path)) => {
            if write_document_to_path_for_tab(s, tab_id, path) {
                if let Some(action) = s.pending_after_save.take() {
                    continue_pending_save_and_close(s, action, tx);
                }
            } else {
                s.pending_after_save = None;
            }
        }
        Ok(None) => {
            s.pending_after_save = None;
        }
        Err(e) => {
            s.pending_after_save = None;
            s.error = Some(error_save_dialog(s.appearance.language, &e));
        }
    }
}

fn request_save_as_for_tab(s: &mut State, tab_id: u64, tx: &mut Tx) {
    s.error = None;
    let lang = s.appearance.language;
    let t = strings(lang);
    let doc_ref = s
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .and_then(Tab::as_document);
    let default_name = doc_ref
        .map(|doc| doc.title(lang))
        .unwrap_or_else(|| t.untitled_doc.to_owned());
    let directory = doc_ref
        .and_then(OpenDocument::path)
        .and_then(|p| p.parent())
        .filter(|d| !d.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let options = FileDialogOptions {
        title: t.save_markdown_title.into(),
        directory,
        file_name: Some(default_name),
        filters: vec![
            (
                "Markdown".into(),
                vec!["md".into(), "markdown".into(), "mdx".into()],
            ),
            (t.all_files_filter.into(), vec!["*".into()]),
        ],
        ..Default::default()
    };
    tx.save_file(options, move |s: &mut State, result, tx| {
        save_dialog_result_for_tab(s, tab_id, result, tx);
    });
}

fn request_save_as(s: &mut State, tx: &mut Tx) {
    let tab_id = s.active_tab().id;
    request_save_as_for_tab(s, tab_id, tx);
}

fn save_active_document(s: &mut State, tx: &mut Tx) {
    let tab_id = s.active_tab().id;
    let existing_path = s.active_document().and_then(|doc| match &doc.origin {
        DocumentOrigin::File(path) => Some(path.clone()),
        DocumentOrigin::Untitled => None,
    });
    if let Some(path) = existing_path {
        write_document_to_path_for_tab(s, tab_id, path);
    } else if s.active_document().is_some() {
        request_save_as_for_tab(s, tab_id, tx);
    }
}

fn execute_close_action_force(s: &mut State, action: UnsavedConfirmAction, tx: &mut Tx) {
    match action {
        UnsavedConfirmAction::CloseTab(id) => {
            s.close_tab_by_id(&id.to_string());
        }
        UnsavedConfirmAction::CloseOtherTabs(id) => {
            s.close_other_tabs(&id.to_string());
        }
        UnsavedConfirmAction::CloseTabsToLeft(id) => {
            s.close_tabs_to_left(&id.to_string());
        }
        UnsavedConfirmAction::CloseTabsToRight(id) => {
            s.close_tabs_to_right(&id.to_string());
        }
        UnsavedConfirmAction::CloseWindow => {
            s.persist_config();
            tx.close_window();
        }
        UnsavedConfirmAction::QuitApp => {
            s.persist_config();
            tx.quit();
        }
    }
}

fn continue_pending_save_and_close(s: &mut State, action: UnsavedConfirmAction, tx: &mut Tx) {
    let dirty_ids = s.dirty_tabs_for(action);
    for tid in dirty_ids {
        let path = s
            .tabs
            .iter()
            .find(|t| t.id == tid)
            .and_then(Tab::as_document)
            .and_then(OpenDocument::path)
            .map(Path::to_path_buf);
        if let Some(path) = path
            && !write_document_to_path_for_tab(s, tid, path)
        {
            s.pending_after_save = None;
            return;
        }
    }

    let remaining = s.dirty_tabs_for(action);
    if let Some(&first_untitled_id) = remaining.first() {
        if let Some(idx) = s.tabs.iter().position(|t| t.id == first_untitled_id) {
            s.commit_active_document_block();
            s.active = idx;
        }
        s.pending_after_save = Some(action);
        request_save_as_for_tab(s, first_untitled_id, tx);
    } else {
        execute_close_action_force(s, action, tx);
    }
}

fn handle_close_request(s: &mut State, _tx: &mut Tx) -> CloseResponse {
    s.reconcile_all_dirty_flags();
    if s.has_unsaved_documents() {
        s.tab_context_menu = None;
        s.settings = None;
        s.unsaved_confirm = Some(UnsavedConfirmAction::CloseWindow);
        CloseResponse::Defer
    } else {
        s.persist_config();
        CloseResponse::Close
    }
}

fn handle_quit_request(s: &mut State, _tx: &mut Tx) -> QuitResponse {
    s.reconcile_all_dirty_flags();
    if s.has_unsaved_documents() {
        s.tab_context_menu = None;
        s.settings = None;
        s.unsaved_confirm = Some(UnsavedConfirmAction::QuitApp);
        QuitResponse::Defer
    } else {
        s.persist_config();
        QuitResponse::Quit
    }
}

fn unsaved_confirm_dialog(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(action) = s.unsaved_confirm else {
        return;
    };
    let lang = s.appearance.language;
    let t = strings(lang);
    let dirty_ids = s.dirty_tabs_for(action);
    let names: Vec<String> = s
        .tabs
        .iter()
        .filter(|tab| dirty_ids.contains(&tab.id))
        .map(|tab| tab.title(lang))
        .collect();
    let desc = i18n::unsaved_confirm_description(lang, &names);

    let footer = row()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(t.unsaved_cancel)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut State| {
                    s.unsaved_confirm = None;
                    s.pending_after_save = None;
                })
                .build(k)
                .key("unsaved-confirm-cancel"),
        )
        .child(
            Button::new(t.unsaved_discard)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press_tx(|s: &mut State, tx| {
                    if let Some(action) = s.unsaved_confirm.take() {
                        s.pending_after_save = None;
                        execute_close_action_force(s, action, tx);
                    }
                })
                .build(k)
                .key("unsaved-confirm-discard"),
        )
        .child(
            Button::new(t.unsaved_save)
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press_tx(|s: &mut State, tx| {
                    if let Some(action) = s.unsaved_confirm.take() {
                        continue_pending_save_and_close(s, action, tx);
                    }
                })
                .build(k)
                .key("unsaved-confirm-save"),
        );

    Dialog::new("unsaved-confirm", t.unsaved_confirm_title)
        .open(true)
        .width(420.0)
        .fit()
        .description(desc)
        .close_label(t.unsaved_cancel)
        .on_close(|s: &mut State| {
            s.unsaved_confirm = None;
            s.pending_after_save = None;
        })
        .footer(footer)
        .build(k, overlays);
}

fn shortcut_label(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

fn shortcut_help_keys(key: &'static str) -> [HelpKey; 2] {
    if cfg!(target_os = "macos") {
        [HelpKey::cmd(), HelpKey::text(key)]
    } else {
        [HelpKey::text("Ctrl"), HelpKey::text(key)]
    }
}

fn toggle_document_mode(s: &mut State) {
    s.outline_drag = None;
    s.outline_minimap_open = false;
    if let Some(document) = s.active_document_mut() {
        match document.mode {
            DocumentMode::Preview => document.switch_to_source(),
            DocumentMode::Source => document.switch_to_preview(),
        }
    }
}

fn handle_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.updater.has_open_dialog() || s.unsaved_confirm.is_some() {
        return false;
    }
    let cmd_ch = format::command_char(&ev.key);
    if ev.mods.cmd && !ev.mods.alt && !ev.mods.shift && cmd_ch == Some(',') {
        s.tab_context_menu = None;
        if s.settings.is_some() {
            s.settings = None;
        } else {
            s.open_settings();
        }
        return true;
    }
    if s.settings.is_some() {
        return false;
    }
    if ev.key == Key::Escape && s.tab_context_menu.is_some() {
        s.tab_context_menu = None;
        return true;
    }
    if ev.key == Key::Escape
        && let Some(doc) = s.active_document_mut()
    {
        if doc.code_lang_picker.is_some() {
            doc.code_lang_picker = None;
            return true;
        }
        if doc.block_menu.is_some() {
            doc.block_menu = None;
            return true;
        }
        if doc.format_block_picker {
            doc.format_block_picker = false;
            return true;
        }
        if let Some(lp) = doc.link_popover.take() {
            tx.focus(format::target_widget_key(lp.block_id, lp.table_cell), false);
            return true;
        }
    }
    if ev.key == Key::Escape
        && s.error.is_some()
        && s.active_document()
            .is_none_or(|d| d.focused_block.is_none() && d.active_code_block.is_none())
    {
        s.error = None;
        return true;
    }
    if ev.mods.cmd
        && !ev.mods.alt
        && let Some(doc) = s.active_document_mut()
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
    if let Some(doc) = s.active_document_mut()
        && doc.mode == DocumentMode::Preview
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
    if ev.key == Key::Tab && ev.mods.ctrl && !ev.mods.alt {
        s.cycle_tab(if ev.mods.shift { -1 } else { 1 });
        return true;
    }
    if ev.mods.cmd && !ev.mods.alt && ev.mods.shift && cmd_ch == Some('s') {
        if s.active_document().is_some() {
            request_save_as(s, tx);
            return true;
        }
        return false;
    }
    if !ev.mods.cmd || ev.mods.alt || ev.mods.shift {
        return false;
    }
    let Some(ch) = cmd_ch else {
        return false;
    };
    if ch == 't' {
        s.new_empty_tab();
        true
    } else if ch == 'o' {
        request_open_file(s, tx);
        true
    } else if ch == 'n' {
        open_blank_document(s);
        true
    } else if ch == 'w' {
        s.request_close_active_tab()
    } else if ch == 's' {
        if s.active_document().is_some() {
            save_active_document(s, tx);
            true
        } else {
            false
        }
    } else if ch == '/' {
        if s.active_document().is_some() {
            toggle_document_mode(s);
            true
        } else {
            false
        }
    } else if let Some(n) = ch.to_digit(10)
        && (1..=9).contains(&n)
    {
        s.tab_context_menu = None;
        s.outline_drag = None;
        s.outline_minimap_open = false;
        if n == 9 {
            if s.tabs.len() > 1 {
                s.commit_active_document_block();
                s.active = s.tabs.len() - 1;
                s.error = None;
                true
            } else {
                false
            }
        } else {
            let idx = (n - 1) as usize;
            if idx < s.tabs.len() {
                s.commit_active_document_block();
                s.active = idx;
                s.error = None;
                true
            } else {
                false
            }
        }
    } else {
        false
    }
}

fn tab_bar(s: &State, insets: ChromeInsets, k: &Kit, cx: &Cx<State>) -> El {
    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let height = if insets.height > 0.0 {
        insets.height
    } else {
        TITLEBAR_HEIGHT
    };
    let active_id = s.active_tab().key_id();
    let only_empty = s.tabs.len() == 1 && s.tabs[0].is_empty();
    let ctx_tab_id = s.tab_context_menu.as_ref().map(|m| m.tab_id);
    let items = s.tabs.iter().map(|tab| {
        let tab_id = tab.id;
        let dirty = tab.as_document().is_some_and(OpenDocument::is_dirty);
        TabItem::new(tab.key_id(), tab.title(lang))
            .icon(if tab.is_empty() {
                &MARKDOWN_MARK
            } else {
                &glyphs::FILE_TEXT
            })
            .status(dirty.then_some(TabItemStatus::Attention))
            .closable(!(only_empty && tab.is_empty()))
            .marked(ctx_tab_id == Some(tab_id))
            .decorate(move |el, _| {
                el.on_secondary_press(move |s: &mut State, press, _| {
                    s.tab_context_menu = Some(TabContextMenuState {
                        tab_id,
                        x: press.x,
                        y: press.y,
                    });
                })
            })
    });
    let new_tab = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(t.new_tab_action)
        .help(format!("{} ({})", t.new_tab_action, shortcut_label("T")))
        .on_press(State::new_empty_tab)
        .build(k)
        .key("new-tab-button")
        .no_window_drag();
    let strip = TabStrip::new("tab-strip", TabOrientation::Horizontal)
        .fill(c.page)
        .viewport_width(cx.layout_size("tab-strip").map(|[w, _]| w))
        .overflow(TabOverflow::HORIZONTAL_DEFAULT)
        .active(Some(active_id.as_str()))
        .drag_state(&s.tab_drag, |s: &mut State| &mut s.tab_drag)
        .words(tab_words(lang))
        .close_tab_stop(true)
        .hover_none(true)
        .tabs(items)
        .trailing_action(new_tab)
        .on_select(|s: &mut State, id, _| s.select_tab_by_id(id))
        .on_close(|s: &mut State, id, _| s.request_close_tab_by_id(id))
        .on_reorder(|s: &mut State, r, _| s.reorder_tab(r))
        .build(k);

    let mut titlebar = WindowTitlebar::from_insets(insets)
        .key("tab-bar")
        .height(height)
        .leading_padding(8.0)
        .trailing_padding(8.0)
        .fill(c.page)
        .tabs(strip);
    if let Some(indicator) = updater::update_indicator(s, k) {
        titlebar = titlebar.trailing(indicator);
    }
    titlebar.build(k)
}

fn tab_context_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(menu) = &s.tab_context_menu else {
        return;
    };
    let Some(idx) = s.tabs.iter().position(|t| t.id == menu.tab_id) else {
        return;
    };
    let t = strings(s.appearance.language);
    let only_empty = s.tabs.len() == 1 && s.tabs[0].is_empty();
    let can_close = !(only_empty && s.tabs[idx].is_empty());
    let can_close_others = s.tabs.len() > 1;
    let can_close_left = idx > 0;
    let can_close_right = idx + 1 < s.tabs.len();

    let id_close = s.tabs[idx].key_id();
    let id_others = id_close.clone();
    let id_left = id_close.clone();
    let id_right = id_close.clone();

    let _ = Menu::new("tab-context")
        .label(t.tab_context_menu)
        .at(menu.x, menu.y)
        .min_width(176.0)
        .open(true)
        .modal_secondary_repost(true)
        .on_close(|s: &mut State| {
            s.tab_context_menu = None;
        })
        .item(
            MenuItem::new(t.close_tab)
                .key("tab-ctx-close")
                .disabled(!can_close)
                .on_select(move |s: &mut State| s.request_close_tab_by_id(&id_close)),
        )
        .separator()
        .item(
            MenuItem::new(t.close_other_tabs)
                .key("tab-ctx-close-others")
                .disabled(!can_close_others)
                .on_select(move |s: &mut State| s.request_close_other_tabs(&id_others)),
        )
        .item(
            MenuItem::new(t.close_left_tabs)
                .key("tab-ctx-close-left")
                .disabled(!can_close_left)
                .on_select(move |s: &mut State| s.request_close_tabs_to_left(&id_left)),
        )
        .item(
            MenuItem::new(t.close_right_tabs)
                .key("tab-ctx-close-right")
                .disabled(!can_close_right)
                .on_select(move |s: &mut State| s.request_close_tabs_to_right(&id_right)),
        )
        .build(k, overlays);
}

fn settings_button(s: &State, k: &Kit) -> El {
    let t = strings(s.appearance.language);
    let c = &k.c;
    let open = s.settings.is_some();
    let fill = if open {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.09 });
    let button = row()
        .key("settings-button")
        .role("button")
        .label(t.settings)
        .help(t.settings)
        .help_keys(shortcut_help_keys(","))
        .help_side(Side::Right)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .pin(Some(10.0), None, None, Some(10.0))
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .on_press(|s: &mut State| {
            if s.settings.is_some() {
                s.settings = None;
            } else {
                s.open_settings();
            }
        })
        .child(
            icon(&SETTINGS_ICON, 16.0)
                .color(if open { c.text_base } else { c.icon_muted })
                .a11y_hidden(),
        );
    k.focus_ring(button, 2.0, 2.0)
}

fn mode_toggle(document: &OpenDocument, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let source_mode = document.mode == DocumentMode::Source;
    let (label, glyph) = if source_mode {
        (t.preview, &PREVIEW_EYE_ICON)
    } else {
        (t.source, &SOURCE_CODE_ICON)
    };
    let fill = if source_mode {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.09 });
    let button = row()
        .key("mode-toggle")
        .role("button")
        .label(label)
        .help(label)
        .help_keys(shortcut_help_keys("/"))
        .help_side(Side::Left)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .pin(None, Some(10.0), Some(14.0), None)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .on_press(toggle_document_mode)
        .child(
            icon(glyph, 16.0)
                .color(if source_mode {
                    c.text_base
                } else {
                    c.icon_muted
                })
                .a11y_hidden(),
        );
    k.focus_ring(button, 2.0, 2.0)
}

fn outline_toggle(document: &OpenDocument, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let fill = if document.outline_open {
        c.layer_02
    } else {
        k.alpha(c.page, 0.88)
    };
    let button = row()
        .key("outline-toggle")
        .role("button")
        .label(t.outline)
        .help(t.outline)
        .help_side(Side::Right)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .absolute(10.0, 10.0)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(6.0)
        .fill(fill)
        .hover(c.hover)
        .press(c.pressed)
        .on_press_tx(|s: &mut State, tx| {
            s.outline_drag = None;
            s.outline_minimap_open = false;
            if let Some(document) = s.active_document_mut() {
                if document.mode == DocumentMode::Source {
                    document.switch_to_preview();
                    document.outline_open = true;
                    tx.instant();
                } else {
                    document.outline_open = !document.outline_open;
                }
            }
        })
        .child(text("☰").font(k.ty.ui_medium).color(c.icon_muted));
    k.focus_ring(button, 2.0, 2.0)
}

fn outline_panel(
    headings: &[Heading],
    active_key: Option<&str>,
    tab_id: u64,
    structure_rev: u64,
    width: f32,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let dark = k.dark;
    let panel_kit = k.clone();
    let active_owned = active_key.map(str::to_owned);
    let list = memo(
        format!("outline-list-{tab_id}"),
        (structure_rev, active_owned.clone(), lang, dark),
        || {
            let c = &panel_kit.c;
            let mut list = col().w_full().gap(2.0).padding(8.0).pb(48.0);
            if headings.is_empty() {
                list = list.child(
                    row().w_full().h(32.0).px(10.0).center_y().child(
                        text(t.no_headings)
                            .font(panel_kit.ty.small)
                            .color(c.text_faint),
                    ),
                );
                return list;
            }
            for h in headings {
                let is_active = active_owned.as_deref() == Some(h.key.as_str());
                let key_for_state = h.key.clone();
                let key = h.key.clone();
                let row_key = format!("outline-row-{}", h.key);
                let label = jump_to_heading(lang, &h.text);
                let indent = 10.0 + (h.level.saturating_sub(1) as f32) * 14.0;
                let active_fill = if is_active {
                    panel_kit.alpha(c.text_base, if dark { 0.10 } else { 0.06 })
                } else {
                    Color::TRANSPARENT
                };
                list = list.child(
                    row()
                        .key(row_key)
                        .role("button")
                        .label(label)
                        .focusable(true)
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .h(30.0)
                        .pl(indent)
                        .pr(8.0)
                        .center_y()
                        .radius(5.0)
                        .fill(active_fill)
                        .hover(c.hover)
                        .press(c.pressed)
                        .on_press_tx(move |s: &mut State, tx| {
                            if let Some(doc) = s.active_document_mut() {
                                doc.active_heading = Some(key_for_state.clone());
                            }
                            tx.scroll_key_to(key.clone(), 24.0);
                        })
                        .child(
                            text(h.text.clone())
                                .font(if h.level == 1 || is_active {
                                    panel_kit.ty.ui_medium
                                } else {
                                    panel_kit.ty.ui_compact
                                })
                                .color(if h.level == 1 || is_active {
                                    c.text_base
                                } else {
                                    c.text_muted
                                })
                                .truncate(),
                        ),
                );
            }
            list
        },
    );

    col()
        .key("outline-panel")
        .w(width)
        .h_full()
        .fill(outline_surface_bg(k))
        .child(
            row()
                .w_full()
                .h(52.0)
                .pl(50.0)
                .pr(14.0)
                .center_y()
                .child(text(t.outline).font(k.ty.small_medium).color(c.text_muted)),
        )
        .child(
            col()
                .key("outline-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list)
                .scroll_bar(k),
        )
}

fn outline_resize_handle(
    outline_w: f32,
    body_w: f32,
    dragging: bool,
    drawer_spring: Spring,
    lang: Language,
    k: &Kit,
) -> El {
    let overhang = (OUTLINE_HANDLE_WIDTH - OUTLINE_DIVIDER_WIDTH) * 0.5;
    let inset = (OUTLINE_HANDLE_WIDTH - OUTLINE_DIVIDER_ACTIVE_WIDTH) * 0.5;
    let mut indicator = el()
        .key("outline-resize-indicator")
        .pin(Some(inset), Some(0.0), None, Some(0.0))
        .w(OUTLINE_DIVIDER_ACTIVE_WIDTH)
        .fill(k.c.border_focus)
        .a11y_hidden()
        .transition(Transition::none());
    if !dragging {
        indicator = indicator.group_opacity(0.0, 1.0).group_motion(
            Curve::tween(0.10, Easing::EASE_OUT),
            Curve::tween(0.14, Easing::EASE_IN_OUT),
        );
    }

    el().key("outline-resize-handle")
        .role("separator")
        .orientation(Orientation::Vertical)
        .label(strings(lang).resize_outline)
        .cursor(Cursor::ResizeColumn)
        .pin(Some(outline_w - overhang), Some(0.0), None, Some(0.0))
        .w(OUTLINE_HANDLE_WIDTH)
        .fill(Color::TRANSPARENT)
        .hover_group_pointer()
        .motion(drawer_spring)
        .transition(Transition::none())
        .on_drag(move |s: &mut State, d, tx| match d.phase {
            Phase::Down => {
                let start_width = clamp_outline_width(s.outline_width, body_w);
                s.outline_width = start_width;
                s.outline_drag = Some(OutlineDragState { start_width });
            }
            Phase::Move => {
                let Some(drag) = s.outline_drag else {
                    tx.live_only();
                    return;
                };
                let next = clamp_outline_width(drag.start_width + d.dx, body_w);
                if (next - s.outline_width).abs() > 0.01 {
                    s.outline_width = next;
                    tx.instant();
                } else {
                    tx.live_only();
                }
            }
            Phase::Up => {
                let Some(drag) = s.outline_drag.take() else {
                    return;
                };
                if d.cancelled() {
                    s.outline_width = drag.start_width;
                    tx.instant();
                } else {
                    s.persist_config();
                }
            }
        })
        .on_double_press(|s: &mut State| {
            s.outline_drag = None;
            s.outline_width = OUTLINE_PANEL_WIDTH;
            s.persist_config();
        })
        .child(indicator)
}

fn outline_minimap(
    headings: &[Heading],
    active_key: Option<&str>,
    expanded: bool,
    body_h: f32,
    reduced_motion: bool,
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let h1_dash = k.alpha(c.text_base, if k.dark { 0.36 } else { 0.30 });
    let sub_dash = k.alpha(c.text_base, if k.dark { 0.22 } else { 0.18 });
    let row_sub_dash = k.alpha(c.text_base, if k.dark { 0.24 } else { 0.20 });

    let child = if expanded {
        let mut rows = col().w_full().gap(1.0).padding(6.0);
        for h in headings {
            let is_active = active_key == Some(h.key.as_str());
            let key_for_state = h.key.clone();
            let key_for_scroll = h.key.clone();
            let row_key = format!("minimap-row-{}", h.key);
            let label = jump_to_heading(lang, &h.text);
            let indent_extra = (h.level.saturating_sub(2).min(3) as f32) * 10.0;
            let slot_w = 14.0 + indent_extra;
            let dash_slot = if is_active {
                let w = if h.level <= 2 { 12.0 } else { 8.0 };
                row()
                    .w(slot_w)
                    .pl(indent_extra)
                    .center_y()
                    .child(el().w(w).h(2.0).radius(1.0).fill(k.c.border_focus))
            } else if h.level == 1 {
                row()
                    .w(slot_w)
                    .center_y()
                    .child(el().w(12.0).h(1.5).radius(0.75).fill(h1_dash))
            } else if h.level == 2 {
                row()
                    .w(slot_w)
                    .center_y()
                    .child(el().w(10.0).h(1.5).radius(0.75).fill(row_sub_dash))
            } else {
                row().w(slot_w)
            };

            rows = rows.child(
                row()
                    .key(row_key)
                    .role("button")
                    .label(label)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(28.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .hover(c.hover)
                    .press(c.pressed)
                    .on_press_tx(move |s: &mut State, tx| {
                        if let Some(doc) = s.active_document_mut() {
                            doc.active_heading = Some(key_for_state.clone());
                        }
                        tx.scroll_key_to(key_for_scroll.clone(), 24.0);
                    })
                    .child(dash_slot)
                    .child(
                        text(h.text.clone())
                            .font(if h.level == 1 || is_active {
                                k.ty.ui_medium
                            } else {
                                k.ty.ui_compact
                            })
                            .color(if is_active { c.text_base } else { c.text_muted })
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            );
        }

        let card_transition = if reduced_motion {
            Transition::none()
        } else {
            Transition::scale_anchor(0.96, Vec2::new(0.0, 0.0)).springs(SpringPair {
                enter: Spring::new(0.20, 0.0),
                exit: Spring::new(0.15, 0.0),
            })
        };
        let border_color = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.09 });
        let scroll_list = col()
            .w_full()
            .max_h((body_h - 130.0).clamp(180.0, 440.0))
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
            .scroll_bar(k);
        let card_inner = col()
            .w_full()
            .radius(10.0)
            .clip_rounded(10.0)
            .child(scroll_list);
        k.elevate(
            col()
                .key("outline-minimap-card")
                .w(OUTLINE_MINIMAP_CARD_WIDTH)
                .radius(10.0)
                .fill(c.bg_base)
                .border(1.0, border_color)
                .transition(card_transition)
                .child(card_inner),
            &k.elevation.floating,
        )
    } else {
        let mut dashes = col()
            .key("outline-minimap")
            .px(6.0)
            .py(8.0)
            .gap(if headings.len() > 24 { 4.0 } else { 6.0 })
            .max_h((body_h - 140.0).max(160.0))
            .clip_soft(0.0)
            .cursor(Cursor::Pointer);
        let dash_transition = if reduced_motion {
            Transition::none()
        } else {
            Transition::opacity().springs(SpringPair {
                enter: Spring::new(0.16, 0.0),
                exit: Spring::new(0.10, 0.0),
            })
        };
        dashes = dashes.transition(dash_transition);
        for h in headings {
            let is_active = active_key == Some(h.key.as_str());
            let (w, height, radius) = match h.level {
                1 => (16.0, 2.5, 1.25),
                2 => (11.0, 2.0, 1.0),
                _ => (7.0, 1.5, 0.75),
            };
            let color = if is_active {
                k.c.border_focus
            } else if h.level == 1 {
                h1_dash
            } else {
                sub_dash
            };
            dashes = dashes.child(
                el().key(format!("minimap-dash-{}", h.key))
                    .w(w)
                    .h(height)
                    .radius(radius)
                    .fill(color),
            );
        }
        dashes
    };

    col()
        .key("outline-minimap-anchor")
        .pin(
            Some(OUTLINE_MINIMAP_LEFT),
            Some(OUTLINE_MINIMAP_TOP),
            None,
            None,
        )
        .hover_delays(Duration::from_millis(40), Duration::from_millis(120))
        .on_hover_change(|s: &mut State, inside, tx| {
            if s.outline_minimap_open != inside {
                s.outline_minimap_open = inside;
            } else {
                tx.live_only();
            }
        })
        .transition(Transition::none())
        .child(child)
}

pub(crate) fn vertical_rule(k: &Kit) -> El {
    el().w(1.0).h_full().fill(k.c.border_muted)
}

pub(crate) fn horizontal_rule(k: &Kit) -> El {
    el().h(1.0).w_full().fill(k.c.border_muted)
}

fn markdown_style(k: &Kit, width: f32) -> MarkdownStyle {
    let hairline = k.alpha(k.c.text_base, if k.dark { 0.18 } else { 0.09 });
    let soft_fill = k.alpha(k.c.text_base, if k.dark { 0.075 } else { 0.04 });
    let code_fill = k.alpha(k.c.text_base, if k.dark { 0.09 } else { 0.032 });
    let thumb = k.alpha(k.c.text_base, if k.dark { 0.30 } else { 0.28 });
    let thumb_hover = k.alpha(k.c.text_base, if k.dark { 0.48 } else { 0.46 });
    MarkdownStyle::from_kit(k)
        .text_width(width)
        .prose_width(760.0)
        .prose_center(true)
        .table_full_width(true)
        .table_outline(Some(hairline))
        .table_rules(hairline)
        .table_header_rule(hairline)
        .table_header_fill(soft_fill)
        .table_cell_padding(12.0, 7.0)
        .table_row_hover(Some(k.c.hover))
        .table_scroll_bar(thumb, thumb_hover)
        .inline_code_bg(k.alpha(k.c.text_base, if k.dark { 0.12 } else { 0.06 }))
        .inline_code_pad(4.0)
        .code_block(code_fill, hairline)
        .code_block_padding(14.0, 12.0)
        .paragraph_margin(0.0, 14.0)
        .heading_margin(1, 12.0, 16.0)
        .heading_margin(2, 30.0, 12.0)
        .list_margin(4.0, 14.0)
        .quote_margin(12.0, 18.0)
        .code_margin(12.0, 22.0)
}

struct CodeFrameMeta {
    block_id: u64,
    index: usize,
    expanded: bool,
    copied: bool,
    picker_open: bool,
    is_mermaid: bool,
    lang: Language,
    full_source: String,
    full_lines: usize,
}

fn preview_code_slice(body: &str, max_lines: usize) -> &str {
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

fn wrap_code_frame(card: El, language: Option<&str>, meta: CodeFrameMeta, k: &Kit) -> El {
    let CodeFrameMeta {
        block_id,
        index,
        expanded,
        copied,
        picker_open,
        is_mermaid,
        lang,
        full_source,
        full_lines,
    } = meta;
    let t = strings(lang);
    let c = &k.c;
    let source = full_source;
    let lines = full_lines;
    let collapsible = !is_mermaid && lines > COLLAPSE_LINE_COUNT;

    let copy_label = if copied { t.copied } else { t.copy };
    let copy = Button::new(copy_label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut State, tx| {
            tx.copy(&source);
            if let Some(document) = s.active_document_mut() {
                document.copied_block = Some(block_id);
            }
        })
        .build(k)
        .key(format!("copy-code-{index}"));

    let mut controls = row().center_y().gap(4.0);
    if is_mermaid {
        let edit_btn = Button::new(t.edit)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press_tx(move |s: &mut State, tx| {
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
        controls = controls.child(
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
        );
    }
    controls = controls.child(copy);

    let hairline = k.alpha(c.text_base, if k.dark { 0.18 } else { 0.09 });
    let fill = k.alpha(c.text_base, if k.dark { 0.09 } else { 0.032 });
    let header_fill = k.alpha(c.text_base, if k.dark { 0.12 } else { 0.052 });
    let header = row()
        .w_full()
        .h(32.0)
        .px(10.0)
        .center_y()
        .justify_between()
        .fill(header_fill)
        .border_sides([0.0, 0.0, 0.5, 0.0], hairline)
        .child(code_lang_trigger(block_id, language, picker_open, lang, k))
        .child(controls);
    let body = if collapsible && !expanded {
        card.max_h(COLLAPSED_CODE_HEIGHT).clip_soft(18.0)
    } else {
        card
    };

    col().w_full().child(
        col()
            .key(format!("code-frame-{index}"))
            .w_full()
            .fill(fill)
            .border(0.5, hairline)
            .radius(8.0)
            .clip_rounded(8.0)
            .child(header)
            .child(body),
    )
}

fn code_frame(card: El, frame: &CodeFrame<'_>, meta: CodeFrameMeta, k: &Kit) -> El {
    let card = card
        .fill(Color::TRANSPARENT)
        .border(0.0, Color::TRANSPARENT)
        .radius(0.0);
    wrap_code_frame(card, frame.language, meta, k)
}

fn rich_style_for_kit(k: &Kit) -> RichStyle {
    let c = &k.c;
    let link_color = if k.dark {
        rune::oklch(0.72, 0.14, 250.0)
    } else {
        rune::oklch(0.52, 0.16, 252.0)
    };
    RichStyle {
        code_fg: Some(c.text_base),
        code_bg: k.alpha(c.text_base, if k.dark { 0.12 } else { 0.06 }),
        code_block_bg: k.alpha(c.text_base, if k.dark { 0.09 } else { 0.032 }),
        link: link_color,
        quote_bar: k.alpha(c.text_base, if k.dark { 0.28 } else { 0.18 }),
        marker: Some(c.text_muted),
    }
}

fn find_rich_block_mut(
    blocks: &mut BlockStore,
    block_id: u64,
) -> Option<(usize, &mut RichBlockKind, &mut TextEdit)> {
    let idx = blocks.position_by_id(block_id)?;
    match blocks.materialize_mut(idx)? {
        EditorBlock::Rich { kind, edit, .. } => Some((idx, kind, edit)),
        _ => None,
    }
}

fn find_code_block_mut(blocks: &mut BlockStore, block_id: u64) -> Option<&mut TextEdit> {
    match blocks.materialize_by_id_mut(block_id)? {
        EditorBlock::Code { edit, .. } => Some(edit),
        _ => None,
    }
}

struct CodeCardSpec<'a> {
    block_id: u64,
    fence: &'a FenceKind,
    language: Option<&'a str>,
    body: &'a str,
    code_index: usize,
    expanded: bool,
    copied: bool,
    picker_open: bool,
    lang: Language,
}

fn render_code_source_view(body: &str, language: Option<&str>, prose_w: f32, k: &Kit) -> El {
    let wrap_w = (prose_w.min(760.0) - 29.0).max(120.0);
    CodeView::new(body)
        .language_opt(language.map(str::to_owned))
        .style(TextStyle {
            size: 13.0,
            line_height: 20.0,
            ..k.ty.mono
        })
        .line_numbers(false)
        .wrap_anywhere(true)
        .wrap_width(Some(wrap_w))
        .plain()
        .padding(14.0, 12.0)
        .selectable(true)
        .build(k)
}

fn render_code_card(spec: CodeCardSpec<'_>, prose_w: f32, k: &Kit) -> El {
    let CodeCardSpec {
        block_id,
        fence,
        language,
        body,
        code_index,
        expanded,
        copied,
        picker_open,
        lang,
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
        full_source: body.to_owned(),
        full_lines,
    };
    let inner = if is_mermaid {
        let card_content = if body.trim().is_empty() {
            render_code_source_view(body, language, prose_w, k)
        } else {
            let max_diagram_w = (prose_w.min(760.0) - 2.0).max(240.0);
            match mermaid::render_mermaid_drawing(block_id, body, max_diagram_w, k) {
                Ok(diagram) => diagram,
                Err(err_msg) => col()
                    .w_full()
                    .child(mermaid::render_mermaid_error_banner(block_id, &err_msg, k))
                    .child(render_code_source_view(body, language, prose_w, k)),
            }
        };
        wrap_code_frame(card_content, language, meta, k)
    } else if language.is_some_and(|l| l.eq_ignore_ascii_case("diff")) {
        let style = markdown_style(k, prose_w).prose_center(false);
        let raw = blocks::serialize_code_block(fence, display_body);
        let lang_owned = language.map(str::to_owned);
        let frame_kit = k.clone();
        Markdown::new(raw)
            .selectable(true)
            .scroll_wide(true)
            .wrap_anywhere(true)
            .style(style)
            .code_frame_key((
                k.dark,
                expanded,
                copied,
                code_index,
                lang_owned,
                picker_open,
                lang,
                full_lines,
            ))
            .code_frame(move |card, frame| {
                code_frame(
                    card,
                    frame,
                    CodeFrameMeta {
                        block_id: meta.block_id,
                        index: meta.index,
                        expanded: meta.expanded,
                        copied: meta.copied,
                        picker_open: meta.picker_open,
                        is_mermaid: meta.is_mermaid,
                        lang: meta.lang,
                        full_source: meta.full_source.clone(),
                        full_lines: meta.full_lines,
                    },
                    &frame_kit,
                )
            })
            .build(k)
    } else {
        let code_view = render_code_source_view(display_body, language, prose_w, k);
        wrap_code_frame(code_view, language, meta, k)
    };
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
            }
        })
        .on_press_tx(move |s: &mut State, tx| {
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
        .child(inner)
}

#[allow(clippy::too_many_arguments)]
fn render_code_editor_card(
    block_id: u64,
    language: Option<&str>,
    edit: &TextEdit,
    code_index: usize,
    prose_w: f32,
    k: &Kit,
    copied: bool,
    picker_open: bool,
    lang: Language,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let is_mermaid = mermaid::is_mermaid_language(language);
    let hairline = k.alpha(c.text_base, if k.dark { 0.18 } else { 0.09 });
    let fill = k.alpha(c.text_base, if k.dark { 0.09 } else { 0.032 });
    let header_fill = k.alpha(c.text_base, if k.dark { 0.12 } else { 0.052 });
    let copy_source = edit.text.clone();
    let copy_label = if copied { t.copied } else { t.copy };
    let copy_btn = Button::new(copy_label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press_tx(move |s: &mut State, tx| {
            tx.copy(&copy_source);
            if let Some(document) = s.active_document_mut() {
                document.copied_block = Some(block_id);
            }
        })
        .build(k)
        .key(format!("copy-code-{code_index}"));
    let finish_btn = Button::new(t.done)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut State| {
            if let Some(doc) = s.active_document_mut() {
                doc.clear_editor_focus();
            }
        })
        .build(k)
        .key("finish-code-edit");
    let header = row()
        .w_full()
        .h(32.0)
        .px(10.0)
        .center_y()
        .justify_between()
        .fill(header_fill)
        .border_sides([0.0, 0.0, 0.5, 0.0], hairline)
        .child(code_lang_trigger(block_id, language, picker_open, lang, k))
        .child(row().center_y().gap(4.0).child(finish_btn).child(copy_btn));
    let lines = edit.text.split('\n').count().clamp(3, 24);
    let editor = CodeEditor::new(edit)
        .language_opt(language.map(str::to_owned))
        .style(TextStyle {
            size: 13.0,
            line_height: 20.0,
            ..k.ty.mono
        })
        .line_numbers(true)
        .wrap_anywhere(true)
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
        .on_change(move |s: &mut State, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.bump_block_rev(block_id);
                doc.refresh_single_block_metadata(block_id);
                doc.mark_blocks_modified();
                doc.commit_edit_snapshot(block_id, None, true);
            }
        })
        .on_submit(|s: &mut State, _| {
            if let Some(doc) = s.active_document_mut() {
                doc.clear_editor_focus();
            }
        })
        .on_key(|s: &mut State, ev, tx| {
            if ev.key == Key::Escape {
                if let Some(doc) = s.active_document_mut() {
                    if doc.code_lang_picker.is_some() {
                        doc.code_lang_picker = None;
                        return true;
                    }
                    doc.clear_editor_focus();
                }
                tx.blur();
                true
            } else {
                false
            }
        })
        .build(k)
        .key(format!("code-editor-{block_id}"));

    let mut card = col()
        .key(format!("code-block-{block_id}"))
        .w_full()
        .max_w(760.0)
        .self_center()
        .fill(fill)
        .border(0.5, hairline)
        .radius(8.0)
        .clip_rounded(8.0)
        .child(header)
        .child(editor);

    if is_mermaid && !edit.text.trim().is_empty() {
        let max_diagram_w = (prose_w.min(760.0) - 2.0).max(240.0);
        let live_content =
            match mermaid::render_mermaid_drawing(block_id, &edit.text, max_diagram_w, k) {
                Ok(diagram) => diagram,
                Err(err_msg) => mermaid::render_mermaid_error_banner(block_id, &err_msg, k),
            };
        card = card.child(el().w_full().h(0.5).fill(hairline)).child(
            col()
                .key(format!("mermaid-live-preview-{block_id}"))
                .w_full()
                .child(live_content),
        );
    }

    card
}

struct HitTextCache {
    sans: String,
    mono: String,
    epoch: u64,
    calls: u32,
    ts: rune::text::TextSystem,
}

thread_local! {
    static HIT_TEXT_SYSTEM: std::cell::RefCell<Option<HitTextCache>> =
        const { std::cell::RefCell::new(None) };
}

fn with_hit_text_system<R>(
    sans: &str,
    mono: &str,
    f: impl FnOnce(&mut rune::text::TextSystem) -> R,
) -> R {
    HIT_TEXT_SYSTEM.with_borrow_mut(|slot| {
        let current_epoch = rune::text::font_epoch();
        match slot.as_mut() {
            None => {
                *slot = Some(HitTextCache {
                    sans: sans.to_owned(),
                    mono: mono.to_owned(),
                    epoch: current_epoch,
                    calls: 0,
                    ts: rune::text::TextSystem::new(&[], (sans, mono)),
                });
            }
            Some(cache) => {
                if cache.sans != sans || cache.mono != mono {
                    cache.ts.set_families(sans, mono);
                    sans.clone_into(&mut cache.sans);
                    mono.clone_into(&mut cache.mono);
                    cache.epoch = rune::text::font_epoch();
                } else if cache.epoch != current_epoch {
                    cache.ts = rune::text::TextSystem::new(&[], (sans, mono));
                    cache.epoch = rune::text::font_epoch();
                }
            }
        }
        let cache = slot.as_mut().expect("hit text system initialized");
        cache.calls = cache.calls.wrapping_add(1);
        if cache.calls.is_multiple_of(256) {
            cache.ts.end_commit();
        }
        f(&mut cache.ts)
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_test_rich_edit(
    edit: &TextEdit,
    font_style: TextStyle,
    rich_style: RichStyle,
    align: Align,
    center_y: bool,
    sans_family: &str,
    mono_family: &str,
    box_w: f32,
    box_h: f32,
    click_x: f32,
    click_y: f32,
) -> usize {
    if edit.text.is_empty() {
        return 0;
    }
    let flat_spans = if edit.is_plain() {
        Vec::new()
    } else {
        let (spans, _, _, _) = edit.rich_display_specs(font_style, rich_style);
        rune::text::flatten_spans(&spans)
    };
    let parley_align = match align {
        Align::Start => rune::text::parley::Alignment::Start,
        Align::Center => rune::text::parley::Alignment::Center,
        Align::End => rune::text::parley::Alignment::End,
    };
    let options = rune::text::RichLayoutOptions::new()
        .align(parley_align)
        .wrap_anywhere();
    let max_width = (box_w > 0.0 && box_w.is_finite()).then_some(box_w);
    let idx = with_hit_text_system(sans_family, mono_family, |ts| {
        let layout =
            ts.layout_rich_with(&edit.text, &flat_spans, font_style, 1.0, max_width, options);
        let y = if center_y {
            let text_h = rune::text::layout_height(&layout, font_style, 1.0);
            let y_off = ((box_h - text_h) * 0.5).max(0.0);
            (click_y - y_off).max(0.0)
        } else {
            click_y
        };
        rune::text::cursor_from_point(&layout, click_x, y).index()
    });
    edit.text.floor_char_boundary(idx.min(edit.text.len()))
}

fn rich_text_style(kind: RichBlockKind, k: &Kit) -> TextStyle {
    if let Some(lvl) = kind.heading_level() {
        let (size, weight, lh) = match lvl {
            1 => (26.0, 700.0, 36.0),
            2 => (20.0, 600.0, 30.0),
            3 => (16.5, 600.0, 25.0),
            4 => (15.0, 600.0, 22.5),
            _ => (14.0, 600.0, 21.0),
        };
        return TextStyle {
            size,
            weight,
            line_height: lh,
            ..k.ty.body
        };
    }
    if kind.is_quote() {
        TextStyle {
            size: 14.5,
            line_height: 23.0,
            ..k.ty.body
        }
    } else {
        TextStyle {
            size: 15.0,
            line_height: 25.0,
            ..k.ty.body
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rich_block_widget(
    doc_tab_id: u64,
    block_id: u64,
    kind: RichBlockKind,
    edit: &TextEdit,
    ordered_num: Option<usize>,
    rich_style: RichStyle,
    focused_here: bool,
    selection: Option<(usize, usize)>,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let font_style = rich_text_style(kind, k);
    let text_color = match kind {
        RichBlockKind::Quote { .. } => c.text_muted,
        RichBlockKind::Task { checked: true, .. } => c.text_muted,
        _ => c.text_base,
    };

    let field = if !focused_here {
        let mut box_el = col()
            .key(format!("rich-block-{block_id}"))
            .label(kind.a11y_label(lang))
            .w_full()
            .min_h(font_style.line_height)
            .cursor(Cursor::Text)
            .on_layout_tx(move |s: &mut State, rect, tx| {
                if s.active_tab().id != doc_tab_id {
                    tx.live_only();
                    return;
                }
                if let Some(doc) = s.active_document_mut() {
                    let doc_rect = [rect[0], rect[1] - doc.canvas_y, rect[2], rect[3]];
                    doc.rich_field_doc_rects.insert(block_id, doc_rect);
                }
                tx.live_only();
            })
            .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
                if d.phase != Phase::Down {
                    return;
                }
                let (sans, mono) = s.appearance.font_families();
                if let Some(doc) = s.active_document_mut() {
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
                            let a = edit
                                .text
                                .floor_char_boundary(anchor.offset.min(edit.text.len()));
                            let f = edit.text.floor_char_boundary(caret.min(edit.text.len()));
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
                }
            });
        let valid_highlight = selection.and_then(|(sa, sb)| {
            let len = edit.text.len();
            let a = edit.text.floor_char_boundary(sa.min(len));
            let b = edit.text.floor_char_boundary(sb.min(len));
            (a < b).then_some(TextHighlight::new(a..b, k.selection()))
        });
        if !edit.text.is_empty() {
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
            if let Some(hl) = valid_highlight {
                display = display.text_highlight(hl);
            }
            box_el = box_el.child(display);
        } else if selection.is_some() {
            box_el = box_el.child(
                el().w(6.0)
                    .h(font_style.line_height)
                    .radius(2.0)
                    .fill(k.selection()),
            );
        }
        box_el
    } else {
        let mut field = text_input(edit, font_style)
            .key(format!("rich-block-{block_id}"))
            .label(kind.a11y_label(lang))
            .w_full()
            .wrap_anywhere()
            .color(text_color)
            .caret(c.text_base, k.selection())
            .rich_style(rich_style)
            .pixel_snap(false)
            .on_layout_tx(move |s: &mut State, rect, tx| {
                if s.active_tab().id != doc_tab_id {
                    tx.live_only();
                    return;
                }
                if let Some(doc) = s.active_document_mut() {
                    let doc_rect = [rect[0], rect[1] - doc.canvas_y, rect[2], rect[3]];
                    doc.rich_field_doc_rects.insert(block_id, doc_rect);
                }
                tx.live_only();
            });

        if kind == RichBlockKind::Paragraph {
            field = field.placeholder(t.block_placeholder, c.text_faint);
        }

        field
            .on_edit(move |s: &mut State| {
                let doc = s
                    .active_document_mut()
                    .expect("rich edit requires an open document");
                doc.ensure_edit_snapshot(block_id, None);
                find_rich_block_mut(&mut doc.blocks, block_id)
                    .map_or(&mut doc.fallback_edit, |(_, _, e)| e)
            })
            .on_focus_change(move |s: &mut State, focused, _| {
                if let Some(doc) = s.active_document_mut() {
                    if focused {
                        doc.blocks.clear_focus_except(Some(block_id));
                        doc.focused_block = Some(block_id);
                        doc.active_code_block = None;
                        doc.block_menu = None;
                    } else if doc.focused_block == Some(block_id) && doc.link_popover.is_none() {
                        doc.format_block_picker = false;
                    }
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
            .on_input_copy(move |s: &mut State, _, _| {
                let doc = s.active_document()?;
                doc.blocks
                    .with_block_by_id(block_id, doc.focused_block, |b| {
                        let edit = b.rich_edit()?;
                        selection::rich_selection_clipboard(edit, edit.anchor, edit.focus)
                    })
                    .flatten()
            })
            .on_input_change(move |s: &mut State, _| {
                if let Some(doc) = s.active_document_mut() {
                    doc.slash_dismissed_block = None;
                    doc.format_block_picker = false;
                    let mut full_refresh = false;
                    if let Some((_, kind, edit)) = find_rich_block_mut(&mut doc.blocks, block_id) {
                        let prev_kind = *kind;
                        if !apply_block_input_rule(kind, edit) {
                            apply_inline_input_rule(edit);
                        }
                        if *kind != prev_kind || kind.is_numbered() {
                            full_refresh = true;
                        }
                        if let Some(rest) = edit.text.strip_prefix('/')
                            && !rest.contains('\n')
                        {
                            let count = filter_commands(rest).len();
                            if count == 0 {
                                doc.slash_selected = 0;
                            } else {
                                doc.slash_selected = doc.slash_selected.min(count - 1);
                            }
                        } else {
                            doc.slash_selected = 0;
                        }
                    }
                    doc.bump_block_rev(block_id);
                    if full_refresh {
                        doc.refresh_block_metadata();
                    } else {
                        doc.refresh_single_block_metadata(block_id);
                    }
                    doc.mark_blocks_modified();
                    doc.commit_edit_snapshot(block_id, None, !full_refresh);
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
                doc.ensure_edit_snapshot(block_id, None);
                let outcome = {
                    let Some((_, _, edit)) = find_rich_block_mut(&mut doc.blocks, block_id) else {
                        return false;
                    };
                    handle_smart_paste(edit, content, doc_path.as_deref(), lang)
                };
                match outcome {
                    SmartPasteOutcome::NotHandled => false,
                    SmartPasteOutcome::Applied => {
                        let mut full_refresh = false;
                        if let Some((_, kind, edit)) =
                            find_rich_block_mut(&mut doc.blocks, block_id)
                        {
                            let prev_kind = *kind;
                            apply_block_input_rule(kind, edit);
                            full_refresh = *kind != prev_kind || kind.is_numbered();
                        }
                        doc.bump_block_rev(block_id);
                        if full_refresh {
                            doc.refresh_block_metadata();
                        } else {
                            doc.refresh_single_block_metadata(block_id);
                        }
                        doc.mark_blocks_modified();
                        doc.commit_edit_snapshot(block_id, None, false);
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
                let lang = s.appearance.language;
                let Some(doc) = s.active_document_mut() else {
                    return false;
                };
                let Some(idx) = doc.blocks.position_by_id(block_id) else {
                    return false;
                };

                if ev.mods.cmd
                    && !ev.mods.alt
                    && !ev.mods.shift
                    && format::command_char(&ev.key) == Some('a')
                {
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

                if let Some(fmt) = format_shortcut_for_key(ev) {
                    if matches!(fmt, format::InlineFormat::Link) {
                        doc.open_link_popover(block_id, None, tx);
                        return true;
                    }
                    let snap = doc.snapshot_block_for_history(block_id);
                    if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(idx)
                        && apply_rich_format(edit, fmt)
                    {
                        doc.bump_block_rev(block_id);
                        doc.refresh_single_block_metadata(block_id);
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                        return true;
                    }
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
                        doc.mark_blocks_modified();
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
                            if let Some(EditorBlock::Rich { kind, .. }) =
                                doc.blocks.materialize_mut(idx)
                                && *kind != RichBlockKind::Paragraph
                            {
                                *kind = match kind.list_level() {
                                    Some(l) if l > 0 => kind.with_list_level(l - 1),
                                    _ => kind.strip_container(),
                                };
                                doc.bump_block_rev(block_id);
                                doc.refresh_block_metadata();
                                doc.mark_blocks_modified();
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
                false
            })
            .on_submit(move |s: &mut State, tx| {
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
                            RichBlockKind::Heading(_) | RichBlockKind::Quote { .. } => {
                                RichBlockKind::Paragraph
                            }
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
                        doc.mark_blocks_modified();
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
            })
    };

    match kind {
        RichBlockKind::Quote { .. } => col()
            .w_full()
            .border_sides(
                [3.0, 0.0, 0.0, 0.0],
                k.alpha(c.text_base, if k.dark { 0.28 } else { 0.18 }),
            )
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
                k.ty.body
            };
            let marker_w = (marker_style.size * 1.1).max(16.0).round();
            row()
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
                    size: 14.5,
                    line_height: 25.0,
                    ..k.ty.body
                }
            };
            let marker_w = (marker_style.size * 1.45).max(22.0).round();
            row()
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
                k.alpha(c.text_base, if k.dark { 0.36 } else { 0.26 })
            };
            let mut checkbox = row()
                .key(format!("task-check-{block_id}"))
                .role("button")
                .label(if checked {
                    t.mark_incomplete
                } else {
                    t.mark_complete
                })
                .w(16.0)
                .h(16.0)
                .center()
                .radius(4.0)
                .fill(box_bg)
                .border(1.2, box_border)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| {
                    if let Some(doc) = s.active_document_mut() {
                        let snap = doc.snapshot_block_for_history(block_id);
                        if let Some((_, kind, _)) = find_rich_block_mut(&mut doc.blocks, block_id)
                            && let RichBlockKind::Task { checked: ch, .. } = kind
                        {
                            *ch = !*ch;
                        }
                        doc.bump_block_rev(block_id);
                        doc.mark_blocks_modified();
                        doc.record_block_history(snap, false);
                    }
                });
            if checked {
                checkbox = checkbox.child(
                    icon(&glyphs::CHECK_SMALL, 12.0)
                        .color(Color::WHITE)
                        .a11y_hidden(),
                );
            }
            row()
                .w_full()
                .pl((level as f32) * 20.0)
                .gap(8.0)
                .child(row().h(25.0).center_y().child(checkbox))
                .child(col().grow(1.0).min_w(0.0).child(field))
        }
        _ => field,
    }
}

fn compute_target_slot(
    blocks: &BlockStore,
    block_rects: &HashMap<u64, [f32; 4]>,
    block_doc_y: &HashMap<u64, f32>,
    cached_row_heights: &[f32],
    canvas_y: f32,
    y: f32,
) -> usize {
    let mut slot = 0usize;
    let mut fallback_doc_y = 48.0f32;
    for i in 0..blocks.len() {
        let est_h = cached_row_heights.get(i).copied().unwrap_or(48.0);
        if let Some(id) = blocks.id_at(i) {
            let block_y = block_doc_y
                .get(&id)
                .copied()
                .map(|dy| canvas_y + dy)
                .or_else(|| block_rects.get(&id).map(|r| r[1]))
                .unwrap_or(canvas_y + fallback_doc_y);
            let block_h = block_rects.get(&id).map(|r| r[3]).unwrap_or(est_h);
            if y > block_y + block_h * 0.5 {
                slot = i + 1;
            } else {
                break;
            }
        }
        fallback_doc_y += est_h;
    }
    slot
}

fn block_handle_top_offset(block: &EditorBlock) -> f32 {
    match block {
        EditorBlock::Rich { kind, .. } => match kind.heading_level() {
            Some(1) => 7.0,
            Some(2) => 4.0,
            _ => 1.5,
        },
        EditorBlock::Code { .. } => 5.0,
        EditorBlock::Table { .. } => 7.0,
        EditorBlock::Rule { .. } => 0.0,
        EditorBlock::Html { .. } => 2.0,
    }
}

struct GutterBlockSpec {
    doc_tab_id: u64,
    block_id: u64,
    block_idx: usize,
    badge: &'static str,
    top_gap: f32,
    handle_top_offset: f32,
    always_show_handles: bool,
    menu_open: bool,
    dragging_this: bool,
    dragging_moved: bool,
    drop_here: bool,
}

fn render_block_with_gutter(spec: GutterBlockSpec, content: El, lang: Language, k: &Kit) -> El {
    let GutterBlockSpec {
        doc_tab_id,
        block_id,
        block_idx,
        badge,
        top_gap,
        handle_top_offset,
        always_show_handles,
        menu_open,
        dragging_this,
        dragging_moved,
        drop_here,
    } = spec;
    let t = strings(lang);
    let c = &k.c;

    let add_btn = row()
        .key(format!("block-add-{block_idx}"))
        .role("button")
        .label(t.insert_block_below)
        .help(t.insert_block_below)
        .focusable(true)
        .w(20.0)
        .h(22.0)
        .center()
        .radius(5.0)
        .hover(c.hover)
        .press(c.pressed)
        .cursor(Cursor::Pointer)
        .on_press_tx(move |s: &mut State, tx| {
            if let Some(doc) = s.active_document_mut()
                && let Some(pos) = doc.blocks.position_by_id(block_id)
            {
                doc.insert_paragraph_at(pos + 1, tx);
            }
        })
        .child(icon(&glyphs::PLUS, 12.0).color(c.icon_muted).a11y_hidden());

    let pill_border = k.alpha(c.text_base, if k.dark { 0.14 } else { 0.08 });
    let pill_bg = if menu_open {
        c.layer_02
    } else {
        k.alpha(c.text_base, if k.dark { 0.06 } else { 0.035 })
    };
    let drag_btn = row()
        .key(format!("block-drag-{block_idx}"))
        .role("button")
        .label(t.block_actions_and_drag)
        .help(t.block_drag_help)
        .focusable(true)
        .h(22.0)
        .px(4.0)
        .gap(2.0)
        .center_y()
        .radius(5.0)
        .fill(pill_bg)
        .border(0.5, pill_border)
        .hover(c.hover)
        .press(c.pressed)
        .cursor(Cursor::Grab)
        .on_key(move |s: &mut State, ev, _| {
            let activate = ev.key == Key::Enter || matches!(&ev.key, Key::Text(t) if t == " ");
            if !activate {
                return false;
            }
            if let Some(doc) = s.active_document_mut()
                && let Some(pos) = doc.blocks.position_by_id(block_id)
            {
                doc.block_menu = if doc.block_menu == Some(pos) {
                    None
                } else {
                    doc.code_lang_picker = None;
                    doc.link_popover = None;
                    doc.format_block_picker = false;
                    Some(pos)
                };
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
                        return;
                    };
                    let moved = drag.moved || d.dy.abs() > 4.0;
                    let pointer_y = drag.origin_y + d.dy;
                    let target_slot = if moved {
                        compute_target_slot(
                            &doc.blocks,
                            &doc.block_rects,
                            &doc.block_doc_y,
                            &doc.cached_row_heights,
                            doc.canvas_y,
                            pointer_y,
                        )
                    } else {
                        drag.target_slot
                    };
                    if let Some(drag) = &mut doc.block_drag {
                        drag.moved = moved;
                        drag.target_slot = target_slot;
                    }
                    if moved {
                        doc.block_menu = None;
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
                    } else {
                        doc.block_menu = if doc.block_menu == Some(pos) {
                            None
                        } else {
                            doc.code_lang_picker = None;
                            doc.link_popover = None;
                            doc.format_block_picker = false;
                            Some(pos)
                        };
                    }
                }
            }
        })
        .child(
            text(badge)
                .font(TextStyle::new(10.0, 600.0).lh(12.0))
                .color(c.text_muted)
                .a11y_hidden(),
        )
        .child(icon(&GRIP_ICON, 11.0).color(c.icon_muted).a11y_hidden());

    let mut gutter = row()
        .key("gutter")
        .w(GUTTER_WIDTH)
        .pr(6.0)
        .pt(handle_top_offset)
        .gap(2.0)
        .center_y()
        .child(add_btn)
        .child(drag_btn);
    if !always_show_handles && !menu_open && !dragging_this {
        gutter = gutter.group_opacity(0.0, 1.0);
    }

    let center = col()
        .key(format!("center-{doc_tab_id}-{block_id}"))
        .grow(1.0)
        .min_w(0.0)
        .max_w(PROSE_MAX_WIDTH)
        .on_layout_tx(move |s: &mut State, rect, tx| {
            if s.active_tab().id != doc_tab_id {
                tx.live_only();
                return;
            }
            let changed = s.active_document_mut().is_some_and(|doc| {
                doc.block_rects.insert(block_id, rect);
                doc.block_doc_y.insert(block_id, rect[1] - doc.canvas_y);
                doc.update_active_heading_from_scroll()
            });
            if !changed {
                tx.live_only();
            }
        })
        .child(content);

    let mut line_row = row()
        .w_full()
        .max_w(COLUMN_MAX_WIDTH)
        .self_center()
        .items_start()
        .child(gutter)
        .child(center);
    if dragging_moved {
        line_row = line_row.opacity(0.45);
    }
    let mut wrapped = col().w_full().pt(top_gap).hover_group();
    if drop_here {
        wrapped = wrapped.child(drop_indicator_row(k));
    }
    wrapped.child(line_row)
}

fn drop_indicator_row(k: &Kit) -> El {
    row()
        .key("block-drop-indicator")
        .w_full()
        .max_w(COLUMN_MAX_WIDTH)
        .self_center()
        .child(el().w(GUTTER_WIDTH).h(2.0))
        .child(
            el().grow(1.0)
                .min_w(0.0)
                .max_w(PROSE_MAX_WIDTH)
                .h(2.0)
                .radius(1.0)
                .fill(k.c.border_focus),
        )
}

#[derive(Hash)]
struct EditVisualSig {
    anchor: usize,
    focus: usize,
    focused: bool,
    len: usize,
    preedit: Option<(u64, Option<(usize, usize)>)>,
}

fn edit_visual_sig(edit: &TextEdit) -> EditVisualSig {
    let preedit = edit.preedit().map(|(s, r)| (fnv1a(s), r));
    EditVisualSig {
        anchor: edit.anchor,
        focus: edit.focus,
        focused: edit.focused,
        len: edit.text.len(),
        preedit,
    }
}

fn markdown_document(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    prose_w: f32,
) -> El {
    let t = strings(lang);
    let total_blocks = document.blocks.len();
    if total_blocks == 0 {
        return col()
            .key("markdown-preview")
            .w_full()
            .instant_changes()
            .child(
                col()
                    .key("empty-doc-block")
                    .role("button")
                    .label(t.type_content)
                    .focusable(true)
                    .w_full()
                    .max_w(COLUMN_MAX_WIDTH)
                    .self_center()
                    .pl(GUTTER_WIDTH)
                    .min_h(220.0)
                    .py(8.0)
                    .cursor(Cursor::Text)
                    .on_press_tx(|s: &mut State, tx| {
                        if let Some(doc) = s.active_document_mut() {
                            doc.append_new_block(tx);
                        }
                    })
                    .child(
                        text(t.block_placeholder)
                            .font(k.ty.body)
                            .color(k.c.text_faint),
                    ),
            );
    }

    let prose_key = prose_w as u32;
    let rich_style = rich_style_for_kit(k);
    let row_kit = Rc::new(k.clone());
    let dark = k.dark;

    col()
        .key("markdown-preview")
        .w_full()
        .instant_changes()
        .growth(GrowthSpec::default())
        .virtual_overscan(0.60, 0.50)
        .virtual_rows_version((tab_id, document.structure_rev))
        .virtual_row_heights(|s: &State, i: usize| -> Option<f32> {
            let doc = s.active_document()?;
            if i == doc.blocks.len() {
                return Some(96.0);
            }
            if let Some(block_id) = doc.blocks.id_at(i)
                && doc.expanded_code.contains(&block_id)
            {
                return Some(doc.blocks.estimate_slot_height(i, true));
            }
            doc.cached_row_heights.get(i).copied()
        })
        .virtual_rows(
            total_blocks + 1,
            48.0,
            |s: &State, i: usize| -> Cow<'_, str> {
                let Some(doc) = s.active_document() else {
                    return Cow::Borrowed("empty-row");
                };
                if let Some(k) = doc.cached_row_keys.get(i) {
                    Cow::Borrowed(k.as_str())
                } else if i == doc.blocks.len() {
                    Cow::Borrowed("append-block-area")
                } else {
                    Cow::Borrowed("empty-row")
                }
            },
            move |s: &State, idx: usize| -> El {
                let Some(doc) = s.active_document() else {
                    return el().key("empty-row");
                };
                let doc_tab_id = s.active_tab().id;
                let total = doc.blocks.len();
                let drop_slot = doc
                    .block_drag
                    .as_ref()
                    .filter(|d| d.moved)
                    .map(|d| d.target_slot);
                if idx == total {
                    let drop_at_end = drop_slot == Some(total);
                    return memo(
                        format!("doc-append-{doc_tab_id}"),
                        (total, drop_at_end, dark),
                        || {
                            let append = el()
                                .w_full()
                                .min_h(96.0)
                                .fill(Color::TRANSPARENT)
                                .cursor(Cursor::Text)
                                .on_press_tx(|s: &mut State, tx| {
                                    if let Some(doc) = s.active_document_mut() {
                                        doc.append_new_block(tx);
                                    }
                                });
                            if drop_at_end {
                                col()
                                    .w_full()
                                    .child(drop_indicator_row(&row_kit))
                                    .child(append)
                            } else {
                                append
                            }
                        },
                    );
                }
                let Some(block_id) = doc.blocks.id_at(idx) else {
                    return el().key("empty-row");
                };
                let top_gap = doc.blocks.collapsed_gap_at(idx);
                let block_rev = doc.block_revs.get(&block_id).copied().unwrap_or(0);
                let ordered_num = doc.cached_ordered_nums.get(idx).copied().flatten();
                let code_idx = doc.cached_code_indices.get(idx).copied().flatten();
                let focused_here = doc.focused_block == Some(block_id);
                let active_code_here = doc.active_code_block == Some(block_id);
                let expanded_here = doc.expanded_code.contains(&block_id);
                let copied_here = doc.copied_block == Some(block_id);
                let lang_picker_here = doc
                    .code_lang_picker
                    .as_ref()
                    .is_some_and(|p| p.block_id == block_id);
                let menu_open_here = doc.block_menu == Some(idx);
                let dragging_this = doc.block_drag.as_ref().is_some_and(|d| d.from == idx);
                let dragging_moved =
                    dragging_this && doc.block_drag.as_ref().is_some_and(|d| d.moved);
                let drop_here = drop_slot == Some(idx);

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
                            EditorBlock::Rule { .. } | EditorBlock::Html { .. } => (None, None),
                        };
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
                        #[derive(Hash)]
                        struct RowVersion<E> {
                            idx: usize,
                            total: usize,
                            block_rev: u64,
                            top_gap_bits: u32,
                            ordered_num: Option<usize>,
                            code_idx: Option<usize>,
                            flags: u16,
                            edit_sig: E,
                            sel_range: Option<(usize, usize)>,
                            table_sel: selection::TableVisualSelection,
                            block_selected: bool,
                            prose_key: u32,
                            lang: Language,
                        }
                        let flags = u16::from(focused_here)
                            | (u16::from(active_code_here) << 1)
                            | (u16::from(expanded_here) << 2)
                            | (u16::from(copied_here) << 3)
                            | (u16::from(lang_picker_here) << 4)
                            | (u16::from(menu_open_here) << 5)
                            | (u16::from(dragging_this) << 6)
                            | (u16::from(dragging_moved) << 7)
                            | (u16::from(drop_here) << 8)
                            | (u16::from(dark) << 9);
                        let version = RowVersion {
                            idx,
                            total,
                            block_rev,
                            top_gap_bits: top_gap.to_bits(),
                            ordered_num,
                            code_idx,
                            flags,
                            edit_sig,
                            sel_range,
                            table_sel,
                            block_selected,
                            prose_key,
                            lang,
                        };
                        let row_key = format!("doc-row-{doc_tab_id}-{block_id}");
                        let build_row = || {
                            let inner = match block {
                                EditorBlock::Rich { kind, edit, .. } => rich_block_widget(
                                    doc_tab_id,
                                    block_id,
                                    *kind,
                                    edit,
                                    ordered_num,
                                    rich_style,
                                    focused_here,
                                    sel_range,
                                    lang,
                                    &row_kit,
                                ),
                                EditorBlock::Code {
                                    language,
                                    fence,
                                    edit,
                                    ..
                                } => {
                                    let c_idx = code_idx.unwrap_or(0);
                                    if active_code_here {
                                        render_code_editor_card(
                                            block_id,
                                            language.as_deref(),
                                            edit,
                                            c_idx,
                                            prose_w,
                                            &row_kit,
                                            copied_here,
                                            lang_picker_here,
                                            lang,
                                        )
                                    } else {
                                        render_code_card(
                                            CodeCardSpec {
                                                block_id,
                                                fence,
                                                language: language.as_deref(),
                                                body: &edit.text,
                                                code_index: c_idx,
                                                expanded: expanded_here,
                                                copied: copied_here,
                                                picker_open: lang_picker_here,
                                                lang,
                                            },
                                            prose_w,
                                            &row_kit,
                                        )
                                    }
                                }
                                EditorBlock::Table { table, .. } => render_table_block(
                                    doc_tab_id,
                                    block_id,
                                    block_rev,
                                    table,
                                    rich_style,
                                    focused_here,
                                    table_sel,
                                    prose_w,
                                    lang,
                                    &row_kit,
                                ),
                                EditorBlock::Rule { .. } => col()
                                    .key(format!("rich-rule-{block_id}"))
                                    .w_full()
                                    .py(10.0)
                                    .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                                        if let Some(doc) = s.active_document_mut() {
                                            doc.atomic_drag_start(block_id, d, tx);
                                        }
                                    })
                                    .child(horizontal_rule(&row_kit)),
                                EditorBlock::Html { raw, .. } => {
                                    let style =
                                        markdown_style(&row_kit, prose_w).prose_center(false);
                                    col()
                                        .key(format!("rich-html-{block_id}"))
                                        .w_full()
                                        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                                            if let Some(doc) = s.active_document_mut() {
                                                doc.atomic_drag_start(block_id, d, tx);
                                            }
                                        })
                                        .child(
                                            Markdown::new(raw.clone())
                                                .scroll_wide(true)
                                                .wrap_anywhere(true)
                                                .style(style)
                                                .build(&row_kit),
                                        )
                                }
                            };

                            let mut content = col()
                                .key(format!("preview-block-{idx}"))
                                .w_full()
                                .child(inner);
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

                            render_block_with_gutter(
                                GutterBlockSpec {
                                    doc_tab_id,
                                    block_id,
                                    block_idx: idx,
                                    badge: block.badge(),
                                    top_gap,
                                    handle_top_offset: block_handle_top_offset(block),
                                    always_show_handles: focused_here,
                                    menu_open: menu_open_here,
                                    dragging_this,
                                    dragging_moved,
                                    drop_here,
                                },
                                content,
                                lang,
                                &row_kit,
                            )
                        };
                        if active_code_here {
                            build_row().key(row_key)
                        } else {
                            memo(row_key, version, build_row)
                        }
                    })
                    .unwrap_or_else(|| el().key("empty-row"))
            },
        )
}

fn preview_content(
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    pane_w: f32,
    drawer_spring: Spring,
) -> El {
    let extra_right = (pane_w - (PROSE_MAX_WIDTH + 48.0 + GUTTER_WIDTH))
        .clamp(0.0, GUTTER_WIDTH)
        .floor();
    let prose_w = (pane_w - 48.0 - extra_right - GUTTER_WIDTH)
        .clamp(200.0, PROSE_MAX_WIDTH)
        .floor();
    let hit_kit = k.clone();
    let hit_rich_style = rich_style_for_kit(k);
    col()
        .key("content-pane")
        .motion(drawer_spring)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(k.c.page)
        .child(
            col()
                .key("document-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_drag_auto_scroll(DragAutoScroll::default().on_pointer_drag(true))
                .on_any_press(|s: &mut State, btn, p, tx| {
                    if btn == PointerButton::Primary
                        && !p.touch()
                        && let Some(doc) = s.active_document_mut()
                        && doc.mode == DocumentMode::Preview
                    {
                        doc.selection_drag = None;
                    }
                    tx.live_only();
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
                        || doc.link_popover.is_some()
                        || doc.active_code_block.is_some()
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
                                        let len = edit.text.len();
                                        let a =
                                            edit.text.floor_char_boundary(b.anchor.offset.min(len));
                                        let f =
                                            edit.text.floor_char_boundary(b.focus.offset.min(len));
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
                        match drag {
                            selection::SelectionDrag::Rich {
                                anchor,
                                start_window,
                                mut active_multi,
                            } => {
                                if !active_multi
                                    && (p.window_x - start_window[0])
                                        .hypot(p.window_y - start_window[1])
                                        < 2.0
                                {
                                    tx.live_only();
                                    return;
                                }
                                let Some(target) = doc.hit_test_doc_point(
                                    p.window_x,
                                    p.window_y,
                                    &sans,
                                    &mono,
                                    hit_rich_style,
                                    &hit_kit,
                                ) else {
                                    tx.live_only();
                                    return;
                                };
                                if active_multi || target.block_id != anchor.block_id {
                                    active_multi = true;
                                    doc.selection_drag = Some(selection::SelectionDrag::Rich {
                                        anchor,
                                        start_window,
                                        active_multi,
                                    });
                                    doc.selection = Some(selection::PreviewSelection::Blocks(
                                        selection::MultiBlockSelection {
                                            anchor,
                                            focus: target,
                                        },
                                    ));
                                    if doc.focused_block.is_some() {
                                        doc.clear_editor_focus();
                                        tx.blur();
                                    }
                                    tx.clear_text_selection();
                                    return;
                                }
                                if let Some(EditorBlock::Rich { edit, .. }) =
                                    doc.blocks.materialize_by_id_mut(anchor.block_id)
                                {
                                    let len = edit.text.len();
                                    let a = edit.text.floor_char_boundary(anchor.offset.min(len));
                                    let f = edit.text.floor_char_boundary(target.offset.min(len));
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
                                if !crossed_cell
                                    && (p.window_x - start_window[0])
                                        .hypot(p.window_y - start_window[1])
                                        < 2.0
                                {
                                    tx.live_only();
                                    return;
                                }
                                let out_of_table_v = doc
                                    .block_window_rect(block_id)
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
                                    && target.block_id != block_id
                                {
                                    doc.selection_drag =
                                        Some(selection::SelectionDrag::AtomicBlock {
                                            block_id,
                                            start_window,
                                            active_multi: true,
                                        });
                                    doc.selection = Some(selection::PreviewSelection::Blocks(
                                        selection::MultiBlockSelection {
                                            anchor: selection::DocPoint {
                                                block_id,
                                                offset: 1,
                                            },
                                            focus: target,
                                        },
                                    ));
                                    if doc.focused_block.is_some() {
                                        doc.clear_editor_focus();
                                        tx.blur();
                                    }
                                    tx.clear_text_selection();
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
                                        doc.selection =
                                            Some(selection::PreviewSelection::TableCells(
                                                selection::TableCellSelection {
                                                    block_id,
                                                    anchor: anchor_cell,
                                                    focus: (tr, tc),
                                                },
                                            ));
                                        if doc.focused_block.is_some() {
                                            doc.clear_editor_focus();
                                            tx.blur();
                                        }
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
                                        let len = cell.text.len();
                                        let a =
                                            cell.text.floor_char_boundary(anchor_offset.min(len));
                                        let f = cell.text.floor_char_boundary(cur_off.min(len));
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
                                mut active_multi,
                            } => {
                                if !active_multi
                                    && (p.window_x - start_window[0])
                                        .hypot(p.window_y - start_window[1])
                                        < 2.0
                                {
                                    tx.live_only();
                                    return;
                                }
                                let Some(target) = doc.hit_test_doc_point(
                                    p.window_x,
                                    p.window_y,
                                    &sans,
                                    &mono,
                                    hit_rich_style,
                                    &hit_kit,
                                ) else {
                                    tx.live_only();
                                    return;
                                };
                                if active_multi || target.block_id != block_id {
                                    active_multi = true;
                                    doc.selection_drag =
                                        Some(selection::SelectionDrag::AtomicBlock {
                                            block_id,
                                            start_window,
                                            active_multi,
                                        });
                                    doc.selection = Some(selection::PreviewSelection::Blocks(
                                        selection::MultiBlockSelection {
                                            anchor: selection::DocPoint {
                                                block_id,
                                                offset: 1,
                                            },
                                            focus: target,
                                        },
                                    ));
                                    if doc.focused_block.is_some() {
                                        doc.clear_editor_focus();
                                        tx.blur();
                                    }
                                    tx.clear_text_selection();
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
                        .key("document-canvas")
                        .w_full()
                        .pl(24.0)
                        .pr(24.0 + extra_right)
                        .py(48.0)
                        .on_press_tx(|s: &mut State, tx| {
                            if let Some(doc) = s.active_document_mut()
                                && doc.selection.is_some()
                            {
                                doc.selection = None;
                                doc.selection_drag = None;
                                doc.clear_editor_focus();
                                tx.blur();
                            }
                        })
                        .on_layout_tx(move |s: &mut State, rect, tx| {
                            if s.active_tab().id != tab_id {
                                tx.live_only();
                                return;
                            }
                            let changed = s.active_document_mut().is_some_and(|doc| {
                                if (doc.canvas_y - rect[1]).abs() <= 0.5 {
                                    return false;
                                }
                                doc.canvas_y = rect[1];
                                doc.update_active_heading_from_scroll()
                            });
                            if !changed {
                                tx.live_only();
                            }
                        })
                        .child(
                            col()
                                .key("markdown-column")
                                .w_full()
                                .max_w(COLUMN_MAX_WIDTH)
                                .self_center()
                                .motion(drawer_spring)
                                .child(markdown_document(document, tab_id, lang, k, prose_w)),
                        ),
                )
                .scroll_bar(k),
        )
}

fn source_content(
    document: &OpenDocument,
    lang: Language,
    k: &Kit,
    height: f32,
    drawer_spring: Spring,
) -> El {
    let t = strings(lang);
    col()
        .key("content-pane")
        .motion(drawer_spring)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(k.c.page)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pt(48.0)
                .px(18.0)
                .pb(18.0)
                .child(
                    TextArea::new(&document.edit)
                        .width(None)
                        .rows(28)
                        .max_height(height)
                        .scroll_bar(true)
                        .label(t.markdown_source)
                        .placeholder(t.markdown_placeholder)
                        .on_edit(|s: &mut State| {
                            let doc = s
                                .active_document_mut()
                                .expect("source editor requires an open document");
                            doc.ensure_source_snapshot();
                            &mut doc.edit
                        })
                        .on_change(|s: &mut State, _| {
                            if let Some(document) = s.active_document_mut() {
                                document.commit_source_snapshot();
                            }
                        })
                        .build(k)
                        .key("source-editor"),
                ),
        )
}

fn document_area(
    s: &State,
    document: &OpenDocument,
    tab_id: u64,
    lang: Language,
    k: &Kit,
    cx: &Cx<State>,
) -> El {
    let [body_w, body_h] = cx.layout_size("document-body").unwrap_or([
        DEFAULT_WINDOW_WIDTH,
        DEFAULT_WINDOW_HEIGHT - TITLEBAR_HEIGHT - 1.0,
    ]);
    let outline_w = clamp_outline_width(s.outline_width, body_w);
    let dragging_outline = s.outline_drag.is_some();
    let drawer_spring = if dragging_outline || cx.is_reduced_motion() {
        Spring::NONE
    } else {
        OUTLINE_DRAWER_SPRING
    };
    let slot_w = if document.outline_open {
        outline_w + OUTLINE_DIVIDER_WIDTH
    } else {
        0.0
    };
    let pane_w = (body_w - slot_w).max(OUTLINE_MIN_CONTENT_WIDTH);
    let height = (body_h - 66.0).max(160.0);

    let mut outline_slot = el()
        .key("outline-slot")
        .w(slot_w)
        .h_full()
        .clip_soft(0.0)
        .motion(drawer_spring);
    if document.outline_open {
        let drawer_transition = if dragging_outline || cx.is_reduced_motion() {
            Transition::none()
        } else {
            Transition::move_edge(Edge::Leading)
                .fade_last(0.15)
                .springs(SpringPair {
                    enter: drawer_spring,
                    exit: drawer_spring,
                })
        };
        outline_slot = outline_slot.child(
            row()
                .key("outline-drawer")
                .pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(outline_w + OUTLINE_DIVIDER_WIDTH)
                .h_full()
                .motion(drawer_spring)
                .transition(drawer_transition)
                .child(outline_panel(
                    &document.cached_headings,
                    document.active_heading_key(),
                    tab_id,
                    document.structure_rev,
                    outline_w,
                    lang,
                    k,
                ))
                .child(vertical_rule(k).key("outline-divider")),
        );
    }

    let mut body = row()
        .key("document-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(outline_slot)
        .child(match document.mode {
            DocumentMode::Preview => {
                preview_content(document, tab_id, lang, k, pane_w, drawer_spring)
            }
            DocumentMode::Source => source_content(document, lang, k, height, drawer_spring),
        });
    if document.outline_open {
        body = body.child(outline_resize_handle(
            outline_w,
            body_w,
            dragging_outline,
            drawer_spring,
            lang,
            k,
        ));
    } else if document.mode == DocumentMode::Preview
        && !document.cached_headings.is_empty()
        && pane_w >= 960.0
    {
        body = body.child(outline_minimap(
            &document.cached_headings,
            document.active_heading_key(),
            s.outline_minimap_open,
            body_h,
            cx.is_reduced_motion(),
            lang,
            k,
        ));
    }
    body = body
        .child(outline_toggle(document, lang, k))
        .child(mode_toggle(document, lang, k));
    if dragging_outline {
        body = body.child(
            el().key("outline-drag-shield")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .hit()
                .cursor(Cursor::ResizeColumn)
                .fill(Color::TRANSPARENT)
                .a11y_hidden()
                .transition(Transition::none()),
        );
    }
    body
}

fn empty_surface_tokens(k: &Kit) -> (Color, Color, Color) {
    let text = k.c.text_base;
    let hairline = k.alpha(text, if k.dark { 0.14 } else { 0.09 });
    let btn_bg = if k.dark { k.c.layer_01 } else { k.c.bg_base };
    let hover_border = k.alpha(text, if k.dark { 0.24 } else { 0.16 });
    (hairline, btn_bg, hover_border)
}

struct EmptyPrimaryTokens {
    fill: Color,
    hover: Color,
    pressed: Color,
    ink: Color,
    icon: Color,
    kbd_fill: Color,
    kbd_border: Color,
    kbd_ink: Color,
}

fn empty_primary_tokens(k: &Kit) -> EmptyPrimaryTokens {
    if k.dark {
        EmptyPrimaryTokens {
            fill: rune::oklch(0.875, 0.005, 265.0),
            hover: k.alpha(k.c.white, 0.35),
            pressed: k.alpha(k.c.black, 0.10),
            ink: k.c.page,
            icon: k.c.page,
            kbd_fill: k.alpha(k.c.black, 0.08),
            kbd_border: k.alpha(k.c.black, 0.14),
            kbd_ink: k.alpha(k.c.page, 0.76),
        }
    } else {
        EmptyPrimaryTokens {
            fill: k.c.bg_contrast,
            hover: k.alpha(k.c.white, 0.10),
            pressed: k.alpha(k.c.black, 0.20),
            ink: k.c.text_contrast,
            icon: k.c.text_contrast,
            kbd_fill: k.alpha(k.c.white, 0.12),
            kbd_border: k.alpha(k.c.white, 0.16),
            kbd_ink: k.alpha(k.c.text_contrast, 0.78),
        }
    }
}

fn empty_shortcut_badge(shortcut: String, fill: Color, border: Color, ink: Color) -> El {
    row()
        .h(20.0)
        .px(5.0)
        .center()
        .radius(4.0)
        .fill(fill)
        .border(0.5, border)
        .a11y_hidden()
        .child(
            text(shortcut)
                .font(TextStyle::new(11.0, 500.0).lh(12.0))
                .color(ink),
        )
}

fn empty_secondary_button(
    k: &Kit,
    key: &str,
    glyph: &'static Icon,
    label: &str,
    shortcut_text: Option<String>,
    on_press: fn(&mut State),
) -> El {
    let c = &k.c;
    let (hairline, soft_surface, hover_border) = empty_surface_tokens(k);
    let mut btn = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .h(38.0)
        .px(14.0)
        .center_y()
        .justify_between()
        .gap(8.0)
        .radius(8.0)
        .fill(soft_surface)
        .border(1.0, hairline)
        .hover(c.hover)
        .press(c.pressed)
        .hover_border(hover_border)
        .press_border(hover_border)
        .on_press(on_press)
        .child(
            row()
                .center_y()
                .gap(8.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(icon(glyph, 14.0).color(c.icon_muted))
                .child(
                    text(label.to_owned())
                        .font(k.ty.ui_compact)
                        .color(c.text_base)
                        .truncate(),
                ),
        );
    if let Some(sc) = shortcut_text {
        let kbd_fill = k.alpha(c.text_base, if k.dark { 0.07 } else { 0.045 });
        let kbd_border = k.alpha(c.text_base, if k.dark { 0.12 } else { 0.09 });
        btn = btn.shortcut_hint(sc.clone()).child(empty_shortcut_badge(
            sc,
            kbd_fill,
            kbd_border,
            c.text_muted,
        ));
    }
    k.focus_ring(btn, 2.0, 2.0)
}

fn empty_state(s: &State, k: &Kit) -> El {
    let t = strings(s.appearance.language);
    let c = &k.c;

    let foreground = if s.drag_over {
        col().w_full().grow(1.0).min_h(0.0).center().px(24.0).child(
            col()
                .key("drop-indicator")
                .w(320.0)
                .h(156.0)
                .center()
                .gap(10.0)
                .radius(12.0)
                .fill(k.alpha(c.border_focus, if k.dark { 0.12 } else { 0.06 }))
                .border(1.5, c.border_focus)
                .child(icon(&glyphs::FILE_TEXT, 22.0).color(c.icon_accent))
                .child(text(t.drop_to_open).font(k.ty.ui_medium).color(c.text_base)),
        )
    } else {
        let primary = empty_primary_tokens(k);
        let open_shortcut = shortcut_label("O");
        let open_btn = row()
            .key("open-button")
            .role("button")
            .label(t.open_file)
            .shortcut_hint(open_shortcut.clone())
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .h(40.0)
            .px(14.0)
            .center_y()
            .justify_between()
            .gap(8.0)
            .radius(8.0)
            .fill(primary.fill)
            .hover(primary.hover)
            .press(primary.pressed)
            .on_press_tx(request_open_file)
            .child(
                row()
                    .center_y()
                    .gap(8.0)
                    .min_w(0.0)
                    .a11y_hidden()
                    .child(icon(&glyphs::FOLDER_OPEN, 15.0).color(primary.icon))
                    .child(
                        text(t.open_file)
                            .font(k.ty.ui_medium)
                            .color(primary.ink)
                            .truncate(),
                    ),
            )
            .child(empty_shortcut_badge(
                open_shortcut,
                primary.kbd_fill,
                primary.kbd_border,
                primary.kbd_ink,
            ));
        let open_btn = k.focus_ring(open_btn, 2.0, 2.0);

        let new_btn = empty_secondary_button(
            k,
            "new-document",
            &glyphs::PLUS,
            t.new_document,
            Some(shortcut_label("N")),
            open_blank_document,
        );

        let action_group = col()
            .key("empty-actions")
            .w(260.0)
            .gap(8.0)
            .child(open_btn)
            .child(new_btn);

        let hero_logo = row()
            .key("empty-logo")
            .w(96.0)
            .h(96.0)
            .center()
            .a11y_hidden()
            .child(icon(&MARKDOWN_MARK, 96.0).color(c.text_base));

        let hero_group = col()
            .key("empty-hero")
            .items_center()
            .gap(28.0)
            .child(hero_logo)
            .child(action_group);

        let top_spacer = el().w_full().h(0.0).grow(1.0).min_h(0.0);
        let mut bottom_slot = col()
            .w_full()
            .h(0.0)
            .grow(1.18)
            .min_h(0.0)
            .items_center()
            .px(24.0);

        if !s.recent.is_empty() {
            let mut recent_list = col()
                .key("recent-files")
                .w(320.0)
                .pt(24.0)
                .gap(6.0)
                .child(horizontal_rule(k))
                .child(
                    row().w_full().pt(6.0).px(8.0).child(
                        text(t.recent_files)
                            .font(k.ty.small_medium)
                            .color(c.text_faint),
                    ),
                );
            for (index, path) in s.recent.iter().enumerate() {
                let name = file_name(path);
                let parent = parent_name(path);
                let target = path.clone();
                let mut item_row = row()
                    .key(format!("recent-{index}"))
                    .role("button")
                    .label(name.clone())
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(34.0)
                    .px(8.0)
                    .center_y()
                    .justify_between()
                    .gap(12.0)
                    .radius(6.0)
                    .hover(c.hover)
                    .press(c.pressed)
                    .on_press(move |s: &mut State| load_file(s, &target))
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .center_y()
                            .gap(8.0)
                            .a11y_hidden()
                            .child(icon(&glyphs::FILE_TEXT, 14.0).color(c.icon_muted))
                            .child(
                                text(name)
                                    .font(k.ty.ui_compact)
                                    .color(c.text_base)
                                    .truncate(),
                            ),
                    );
                if let Some(dir) = parent {
                    item_row = item_row.child(
                        text(dir)
                            .font(k.ty.small)
                            .color(c.text_faint)
                            .max_w(140.0)
                            .truncate()
                            .a11y_hidden(),
                    );
                }
                recent_list = recent_list.child(k.focus_ring(item_row, 2.0, 2.0));
            }
            bottom_slot = bottom_slot.child(recent_list);
        }

        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_center()
            .child(top_spacer)
            .child(hero_group)
            .child(bottom_slot)
    };

    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(c.page)
        .clip_soft(0.0)
        .child(foreground)
}

fn error_bar(message: &str, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    row()
        .key("error-bar")
        .w_full()
        .h(32.0)
        .pl(14.0)
        .pr(6.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .fill(k.c.danger.bg)
        .child(
            text(message.to_owned())
                .font(k.ty.small)
                .color(k.c.danger.fg)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .label(t.update_cancel)
                .on_press(|s: &mut State| s.error = None)
                .build(k)
                .key("error-bar-close"),
        )
}

pub(crate) fn kit(dark: bool) -> Kit {
    let mut k = Kit::neutral(dark);
    if !dark {
        k.c.page = k.c.bg_base;
    }
    k.metrics.dialog = Some(DialogMetrics {
        radius: 12.0,
        ..DialogMetrics::kit(&k)
    });
    k.metrics.text_area = Some(TextAreaMetrics {
        style: k.ty.mono,
        padding: 12.0,
    });
    k
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.appearance.theme.is_dark(cx.system_dark());
    let k = kit(dark);
    cx.caption_color(k.c.icon_muted);
    let insets = cx.chrome_insets();
    let mut root = col()
        .key("app")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(tab_bar(s, insets, &k, cx))
        .child(horizontal_rule(&k));
    if let Some(error) = &s.error {
        root = root
            .child(error_bar(error, s.appearance.language, &k))
            .child(horizontal_rule(&k));
    }
    let content = if let Some(document) = s.active_document() {
        document_area(
            s,
            document,
            s.active_tab().id,
            s.appearance.language,
            &k,
            cx,
        )
    } else {
        empty_state(s, &k)
    };
    let base = root
        .child(content)
        .child(settings_button(s, &k))
        .on_drop_hover(|s: &mut State, over, _| s.drag_over = over)
        .on_drop_files(|s: &mut State, files, _| {
            s.drag_over = false;
            if s.active_document().is_some()
                && files.iter().all(|p| is_image_path(p))
                && !files.is_empty()
            {
                let doc_path = s
                    .active_document()
                    .and_then(|d| d.path().map(ToOwned::to_owned));
                let md = files
                    .iter()
                    .map(|p| markdown_image_for_path(p, doc_path.as_deref()))
                    .collect::<Vec<_>>()
                    .join("\n");
                if let Some(doc) = s.active_document_mut() {
                    if let Some(fid) = doc.focused_block {
                        let snap = doc.snapshot_block_for_history(fid);
                        if let Some(block) = doc.blocks.materialize_by_id_mut(fid) {
                            match block {
                                EditorBlock::Rich { edit, .. } => {
                                    edit.insert(&md);
                                    doc.bump_block_rev(fid);
                                    doc.refresh_single_block_metadata(fid);
                                    doc.mark_blocks_modified();
                                    doc.record_block_history(snap, false);
                                }
                                EditorBlock::Table { table, .. } => {
                                    let (ar, ac) = table.active_cell;
                                    if let Some(cell) = table.cell_mut(ar, ac) {
                                        cell.insert(&md);
                                        doc.bump_block_rev(fid);
                                        doc.refresh_single_block_metadata(fid);
                                        doc.mark_blocks_modified();
                                        doc.record_block_history(snap, false);
                                    }
                                }
                                EditorBlock::Code { .. }
                                | EditorBlock::Rule { .. }
                                | EditorBlock::Html { .. } => {}
                            }
                        }
                    } else if doc.mode == DocumentMode::Source {
                        doc.ensure_source_snapshot();
                        doc.edit.insert(&md);
                        doc.commit_source_snapshot();
                    } else {
                        let pos = doc.blocks.len();
                        let tok = doc.begin_splice_history(pos, pos);
                        let new_id = doc.alloc_block_id();
                        doc.blocks.push_block(EditorBlock::Rich {
                            id: new_id,
                            kind: RichBlockKind::Paragraph,
                            edit: new_rich_edit(md, Vec::new()),
                        });
                        doc.refresh_block_metadata();
                        doc.mark_blocks_modified();
                        doc.finish_splice_history(tok, pos + 1);
                    }
                    doc.copied_block = None;
                }
                return;
            }
            if let Some(path) = files.first() {
                load_file(s, path);
            }
        })
        .on_paste(|s: &mut State, text, tx| {
            if let Some(doc) = s.active_document_mut()
                && doc.mode == DocumentMode::Preview
                && doc.selection.is_some()
            {
                doc.replace_selection_with_text(text, tx);
            }
        });
    let mut overlays = Vec::new();
    format_toolbar_overlay(s, &k, cx, &mut overlays);
    table_toolbar_overlay(s, &k, &mut overlays);
    slash_menu_overlay(s, &k, &mut overlays);
    block_menu_overlay(s, &k, &mut overlays);
    code_lang_picker_overlay(s, &k, &mut overlays);
    tab_context_menu_overlay(s, &k, &mut overlays);
    let viewport = cx
        .layout_size("app")
        .unwrap_or([DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT]);
    settings_dialog(s, &k, cx.system_dark(), viewport, &mut overlays);
    unsaved_confirm_dialog(s, &k, &mut overlays);
    updater::update_dialog(s, &k, viewport, &mut overlays);
    rune_kit::root(base, overlays)
}

fn handle_window_placement(s: &mut State, placement: WindowPlacement, tx: &mut Tx) -> bool {
    s.record_window_placement(placement, tx);
    false
}

#[cfg(all(unix, not(target_os = "macos")))]
fn handle_window_geometry(s: &mut State, geometry: WindowGeometry, tx: &mut Tx) -> bool {
    s.record_window_geometry_sample(
        geometry.physical_size,
        geometry.scale_factor,
        geometry.maximized,
        geometry.full_screen,
        tx,
    );
    false
}

fn poll_app(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.poll_window_config_save(now);
    s.poll_dirty_reconciles(now, tx);
    s.updater.poll(now, tx)
}

fn is_headless_cli() -> bool {
    std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--snap" | "--tree" | "--tree-at" | "--scene" | "--script" | "--headless" | "--check"
        )
    })
}

fn scene_release_info() -> updater::ReleaseInfo {
    updater::ReleaseInfo {
        version: "0.2.0".to_owned(),
        tag: "v0.2.0".to_owned(),
        notes: concat!(
            "- Lazy block store with content-fingerprint dirty tracking\n",
            "- Native Mermaid diagram rendering and live preview\n",
            "- Smooth incremental updates in the titlebar"
        )
        .to_owned(),
        html_url: "https://github.com/kurerere/mdx/releases/tag/v0.2.0".to_owned(),
        asset_name: "mdx-v0.2.0-windows-x86_64.zip".to_owned(),
        download_url:
            "https://github.com/kurerere/mdx/releases/download/v0.2.0/mdx-v0.2.0-windows-x86_64.zip"
                .to_owned(),
        asset_size: Some(12_480_000),
        checksum_url: None,
    }
}

fn set_scene_downloading(s: &mut State, progress: f32) {
    let rel = scene_release_info();
    let total = rel.asset_size.unwrap_or(12_480_000);
    let downloaded = ((total as f64) * f64::from(progress)).round() as u64;
    s.updater.phase = updater::UpdatePhase::Downloading {
        release: rel,
        downloaded,
        total: Some(total),
    };
    s.updater.display_progress = progress;
    s.updater.target_progress = progress;
}

fn set_scene_ready(s: &mut State) {
    s.updater.phase = updater::UpdatePhase::ReadyToRestart {
        release: scene_release_info(),
        staged_binary: PathBuf::from("staged-mdx"),
        staging_dir: PathBuf::from("mdx-staging"),
    };
    s.updater.display_progress = 1.0;
    s.updater.target_progress = 1.0;
}

fn main() {
    updater::cleanup_old_binaries();
    settings::register_bundled_fonts();
    let _ = set_app_icon_choice(AppIcon::Pair {
        light: APP_ICON_LIGHT_PNG.to_vec(),
        dark: APP_ICON_DARK_PNG.to_vec(),
    });

    fn load_scene_doc(s: &mut State) {
        let fixture_path = PathBuf::from("README.md");
        let md = std::fs::read_to_string(&fixture_path).unwrap_or_else(|_| {
            concat!(
                "# Document Title\n\n",
                "Sample scene body paragraph for layout inspection.\n\n",
                "| Key | Value |\n",
                "|:--|:--|\n",
                "| `alpha` | `1` |\n\n",
                "```rust\n",
                "fn main() {}\n",
                "```\n",
            )
            .to_owned()
        });
        s.tabs = vec![Tab::document(1, OpenDocument::file(md, fixture_path))];
        s.active = 0;
        s.next_tab_id = 2;
    }

    let headless = is_headless_cli();
    let startup_config = if !headless {
        settings::default_config_path().map(|path| {
            let loaded = settings::load_config_from(&path);
            (path, loaded)
        })
    } else {
        None
    };
    let (initial_window_size, initial_window_maximized) =
        startup_window_config(startup_config.as_ref().and_then(|(_, cfg)| cfg.as_ref()));

    let mut app = App::new(AppSpec::<State> {
        scenes: &[
            ("light", |s| {
                load_scene_doc(s);
                s.appearance.theme = Theme::Light;
            }),
            ("dark", |s| {
                load_scene_doc(s);
                s.appearance.theme = Theme::Dark;
            }),
            ("en", |s| {
                load_scene_doc(s);
                s.appearance.language = Language::En;
            }),
            ("settings", |s| {
                s.settings = Some(SettingsDialogState::default());
            }),
            ("settings-en", |s| {
                s.appearance.language = Language::En;
                s.settings = Some(SettingsDialogState::default());
            }),
            ("settings-dark", |s| {
                s.appearance.theme = Theme::Dark;
                s.settings = Some(SettingsDialogState::default());
            }),
            ("settings-general", |s| {
                s.open_settings();
                if let Some(dialog) = &mut s.settings {
                    dialog.section = settings::SettingsSection::General;
                }
            }),
            ("outline", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut() {
                    document.outline_open = true;
                }
            }),
            ("source", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut() {
                    document.switch_to_source();
                }
            }),
            ("blank", State::reset_to_empty),
            ("blank-dark", |s| {
                s.reset_to_empty();
                s.appearance.theme = Theme::Dark;
            }),
            ("blank-recent", |s| {
                s.reset_to_empty();
                s.recent = vec![
                    PathBuf::from("README.md"),
                    PathBuf::from("AGENTS.md"),
                ];
            }),
            ("multi-tab", |s| {
                let first = OpenDocument::file(
                    "# First Document\n\nPreview content.\n".to_owned(),
                    PathBuf::from("AGENTS.md"),
                );
                let second = OpenDocument::file(
                    "# Second Document\n\nPreview content.\n".to_owned(),
                    PathBuf::from("README.md"),
                );
                s.tabs = vec![
                    Tab::document(1, first),
                    Tab::document(2, second),
                    Tab::empty(3),
                ];
                s.active = 1;
                s.next_tab_id = 4;
            }),
            ("preview-edit", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut()
                    && let Some(id) = document.blocks.id_at(1)
                {
                    document.focus_rich_block(id, Some(12));
                }
            }),
            ("preview-format-bar", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut()
                    && let Some(EditorBlock::Rich { id, edit, .. }) =
                        document.blocks.materialize_mut(1)
                {
                    let block_id = *id;
                    let end = 12.min(edit.text.len());
                    edit.set_selection(0, end);
                    edit.focused = true;
                    document.focused_block = Some(block_id);
                }
            }),
            ("preview-table-edit", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut()
                    && let Some(tid) = document.blocks.first_table_id()
                    && let Some(EditorBlock::Table { table, .. }) =
                        document.blocks.materialize_by_id_mut(tid)
                {
                    table.focus_cell(tid, 1, 0);
                    document.focused_block = Some(tid);
                }
            }),
            ("preview-code-edit", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut()
                    && let Some(cid) = document.blocks.first_code_id()
                    && let Some(EditorBlock::Code { edit, .. }) =
                        document.blocks.materialize_by_id_mut(cid)
                {
                    edit.focused = true;
                    document.active_code_block = Some(cid);
                    document.focused_block = Some(cid);
                }
            }),
            ("preview-slash", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut() {
                    let new_id = document.alloc_block_id();
                    let mut edit = new_rich_edit("/", Vec::new());
                    edit.set_caret(1);
                    edit.focused = true;
                    let pos = 2.min(document.blocks.len());
                    document.blocks.insert_block(
                        pos,
                        EditorBlock::Rich {
                            id: new_id,
                            kind: RichBlockKind::Paragraph,
                            edit,
                        },
                    );
                    document.focused_block = Some(new_id);
                }
            }),
            ("preview-block-menu", |s| {
                load_scene_doc(s);
                if let Some(document) = s.active_document_mut() {
                    document.block_menu = Some(1);
                }
            }),
            ("wide-table", |s| {
                let md = concat!(
                    "## 附录 B: 源码索引\n\n",
                    "| 文件 | 关键函数 | 说明 |\n",
                    "|:--|:--|:--|\n",
                    "| `crates/runtime/src/storage/page_cache.rs` | `mmap()` | MAP_SHARED -> MAP_PRIVATE 映射检查与权限校验 |\n",
                    "| `crates/runtime/src/storage/page_cache.rs:369` | `msync()` | MS_INVALIDATE -> 触发页面缓存失效与磁盘回写 |\n",
                    "| `crates/runtime/src/memory/region_map.rs:190` | `fill_mapped_page()` | 缺页时从文件 pread 读取数据填充物理页面 |\n",
                    "| `crates/runtime/src/memory/region_map.rs:117` | `sync_mapped_region()` | iInval=1 时调用 InvalidateRegionHook 清理映射 |\n",
                    "| `crates/runtime/src/memory/allocator.rs:97` | `invalidate_region_hook()` | 释放物理页，下次访问重新触发缺页异常加载 |\n",
                    "| `crates/runtime/src/io/block_device.rs:191` | `device_pwrite()` | 纯文件驱动写，不经 VMM 映射区域缓存同步 |\n",
                    "| `crates/runtime/src/memory/fault_handler.rs:774` | `handle_shared_fault()` | SHARED 缺页处理与写时回填逻辑 |\n\n",
                    "```rust\n",
                    "let very_long_unbroken_pipeline_call = runtime_manager.prepare_memory_mapped_file_descriptor_with_invalidate_hook(\"crates/runtime/src/memory/region_map.rs\", 190, true, false);\n",
                    "```\n\n",
                    "https://example.invalid/crates/runtime/src/storage/page_cache.rs/very/long/unbroken/path/segment/without/spaces/to/verify/wrapping\n"
                );
                let mut doc = OpenDocument::file(
                    md.to_owned(),
                    PathBuf::from("wide-table.md"),
                );
                if let Some(tid) = doc.blocks.first_table_id()
                    && let Some(EditorBlock::Table { table, .. }) =
                        doc.blocks.materialize_by_id_mut(tid)
                {
                    table.focus_cell(tid, 1, 0);
                    doc.focused_block = Some(tid);
                }
                s.tabs = vec![Tab::document(1, doc)];
                s.active = 0;
            }),
            ("update-available", |s| {
                s.reset_to_empty();
                s.updater.set_available(scene_release_info());
            }),
            ("update-available-dark", |s| {
                s.reset_to_empty();
                s.appearance.theme = Theme::Dark;
                s.updater.set_available(scene_release_info());
            }),
            ("update-confirm", |s| {
                load_scene_doc(s);
                s.updater.set_available(scene_release_info());
                s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmUpdate);
            }),
            ("update-downloading", |s| {
                s.reset_to_empty();
                set_scene_downloading(s, 0.44);
            }),
            ("update-downloading-dark", |s| {
                s.reset_to_empty();
                s.appearance.theme = Theme::Dark;
                set_scene_downloading(s, 0.44);
            }),
            ("update-ready", |s| {
                s.reset_to_empty();
                set_scene_ready(s);
            }),
            ("update-ready-dark", |s| {
                s.reset_to_empty();
                s.appearance.theme = Theme::Dark;
                set_scene_ready(s);
            }),
            ("update-restart", |s| {
                load_scene_doc(s);
                set_scene_ready(s);
                s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmRestart);
            }),
            ("update-changelog", |s| {
                load_scene_doc(s);
                let rel = scene_release_info();
                s.updater.changelog = Some(updater::PendingChangelog {
                    from_version: Some("0.1.2".to_owned()),
                    version: rel.version,
                    tag: rel.tag,
                    notes: rel.notes,
                    html_url: rel.html_url,
                });
            }),
            ("update-changelog-dark", |s| {
                load_scene_doc(s);
                s.appearance.theme = Theme::Dark;
                let rel = scene_release_info();
                s.updater.changelog = Some(updater::PendingChangelog {
                    from_version: Some("0.1.2".to_owned()),
                    version: rel.version,
                    tag: rel.tag,
                    notes: rel.notes,
                    html_url: rel.html_url,
                });
            }),
        ],
        families: (settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT),
        min_size: Some(MIN_WINDOW_SIZE),
        poll: Some(poll_app),
        ..AppSpec::new("mdx", initial_window_size, State::default, view)
    })
    .centered()
    .maximized(initial_window_maximized)
    .titlebar(Titlebar::new(TITLEBAR_HEIGHT))
    .on_key_capture(handle_key)
    .on_open_files(|s, paths, _| open_initial_paths(s, paths))
    .on_focus(|s, focused, _| {
        if focused {
            s.refresh_default_editor_status();
        }
    })
    .on_placement(handle_window_placement)
    .on_close_request(handle_close_request)
    .on_quit_request(handle_quit_request)
    .on_close(|s, _| s.persist_config())
    .on_quit(|s, _| s.persist_config());

    #[cfg(all(unix, not(target_os = "macos")))]
    if !headless && is_wayland_session() {
        app = app.on_window_geometry(handle_window_geometry);
    }

    if let Some((cfg_path, loaded_cfg)) = startup_config {
        app = app.init(move || {
            let mut state = State::default();
            state.apply_loaded_config(cfg_path, loaded_cfg, None);
            state
        });
    }

    if !headless {
        let handle = app.handle();
        let bind_handle = handle.clone();
        let fetch_handle = handle.clone();
        let current_exe = std::env::current_exe().ok();
        let initial_paths: Vec<PathBuf> = rune::extra_args().iter().map(PathBuf::from).collect();
        handle.update(move |s, tx| {
            s.default_editor_backend = Arc::new(default_editor::SystemDefaultEditorBackend);
            s.updater.bind_runtime(bind_handle, current_exe);
            settings::apply_fonts(&s.appearance, tx);
            let current_ver = updater::current_app_version();
            match s.consume_startup_changelog(&current_ver) {
                updater::StartupChangelogAction::ShowImmediate(changelog) => {
                    s.updater.show_changelog(changelog, tx);
                }
                updater::StartupChangelogAction::FetchRemoteTag {
                    from_version,
                    version,
                    tag,
                } => {
                    updater::spawn_changelog_fetch(fetch_handle, from_version, version, tag);
                }
                updater::StartupChangelogAction::None => {}
            }
            if !initial_paths.is_empty() {
                open_initial_paths(s, &initial_paths);
            }
        });
        updater::spawn_startup_check(handle);
    }

    app.run();
}

#[cfg(test)]
pub(crate) const TEST_SAMPLE: &str = r#"# Rune Markdown Preview

一个贴近 Claude Desktop 阅读体验的 Markdown 预览器。拖入 `.md` 文件，或从源码模式继续编辑。

## 环境变量

| 环境变量 | 默认值 | 适用范围 | 说明 |
|:--|:--|:--|:--|
| `APP_DATA_DIR` | `/var/lib/app` | Core | 数据根目录 |
| `APP_GRPC_LISTEN` | `0.0.0:1113` | Core | gRPC 监听地址 |
| `APP_STREAM_LISTEN` | `0.0.0:1114` | Core | 流式 Exec 监听地址 |
| `APP_LOG_MAX_SIZE` | `5m` | Core | 单个日志文件轮转大小 |
| `APP_RPC_PORT` | `1112` | RPC | RPC 监听端口 |

## 格式

段落支持 **强调**、*斜体*、`inline code` 和 [链接](https://github.com/anomalyco/rune)。

- 左侧大纲定位章节
- 代码块带语言标签、复制和折叠
- 表格、任务列表和引用直接渲染

## 代码

```rust
fn main() {
    let document = markdown::load("README.md");
    for block in document.blocks() {
        render(block);
    }
}

fn render(block: Block) {
    match block.kind() {
        BlockKind::Heading => render_heading(block),
        BlockKind::Table => render_table(block),
        BlockKind::Code => render_code(block),
        _ => render_text(block),
    }
}
```

> 拖放 Markdown 文件到窗口任意位置即可打开。
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, Runtime, TitlebarAction};

    fn runtime() -> Runtime<State> {
        settings::register_bundled_fonts();
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut state = State::default();
        state.open_document_in_tab(OpenDocument::file(
            TEST_SAMPLE.to_owned(),
            PathBuf::from("README.md"),
        ));
        let mut rt = Runtime::new(state, view, DEFAULT_WINDOW_SIZE, env);
        rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn default_startup_opens_empty_state_without_sample_document() {
        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.frame(0.0);

        assert!(rt.state.active_document().is_none());
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("open-button").is_some());
        assert!(rt.find("new-document").is_some());
        assert!(rt.find("open-sample").is_none());

        let elements = rt.elements();
        assert!(
            !elements
                .iter()
                .any(|e| e.key.as_deref() == Some("empty-watermark")),
            "empty-watermark must be removed"
        );
        let rect_of = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        let state_rect = rect_of("empty-state");
        let _hero_rect = rect_of("empty-hero");
        let logo_rect = rect_of("empty-logo");
        let actions_rect = rect_of("empty-actions");
        let open_rect = rect_of("open-button");
        let new_rect = rect_of("new-document");

        let cx = |r: [f32; 4]| r[0] + r[2] * 0.5;
        assert!(
            (95.0..=97.0).contains(&logo_rect[2]) && (95.0..=97.0).contains(&logo_rect[3]),
            "empty-logo must be 96x96 pt, got {:?}",
            logo_rect
        );
        assert!(
            (cx(logo_rect) - cx(state_rect)).abs() <= 1.0,
            "logo center x {} must match empty-state center x {}",
            cx(logo_rect),
            cx(state_rect)
        );
        assert!(
            (cx(actions_rect) - cx(state_rect)).abs() <= 1.0,
            "actions center x {} must match empty-state center x {}",
            cx(actions_rect),
            cx(state_rect)
        );
        assert!(
            logo_rect[1] + logo_rect[3] + 20.0 <= actions_rect[1],
            "logo {:?} must sit cleanly above actions {:?}",
            logo_rect,
            actions_rect
        );
        assert!(
            (258.0..=262.0).contains(&open_rect[2]) && (258.0..=262.0).contains(&new_rect[2]),
            "empty buttons must be 260 pt wide: open={}, new={}",
            open_rect[2],
            new_rect[2]
        );
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn dispatch_key(rt: &mut Runtime<State>, ev: KeyEvent) -> bool {
        let mut captured = false;
        rt.update_if(|s, tx| {
            captured = handle_key(s, &ev, tx);
            captured
        });
        if !captured {
            rt.key(ev);
        }
        rt.frame(1.0 / 60.0);
        captured
    }

    fn element_info(rt: &Runtime<State>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    fn colors_close(a: Color, b: Color) -> bool {
        (a.r - b.r).abs() < 0.01
            && (a.g - b.g).abs() < 0.01
            && (a.b - b.b).abs() < 0.01
            && (a.a - b.a).abs() < 0.01
    }

    fn assert_in_viewport(info: &rune::ElementInfo, vp: (f32, f32)) {
        let label = info.key.as_deref().unwrap_or(info.role);
        assert!(
            info.visible[2] > 0.0 && info.visible[3] > 0.0,
            "{label} must have non-empty visible rect, got {:?}",
            info.visible
        );
        assert!(
            info.visible[0] >= -0.5
                && info.visible[1] >= -0.5
                && info.visible[0] + info.visible[2] <= vp.0 + 0.5
                && info.visible[1] + info.visible[3] <= vp.1 + 0.5,
            "{label} visible {:?} escaped viewport {vp:?}",
            info.visible
        );
    }

    fn open_document(s: &State) -> &OpenDocument {
        s.active_document().expect("a document is open")
    }

    fn open_document_mut(s: &mut State) -> &mut OpenDocument {
        s.active_document_mut().expect("a document is open")
    }

    fn active_tab_key(s: &State) -> String {
        format!("t-{}", s.active_tab().key_id())
    }

    fn close_active_tab_button(rt: &mut Runtime<State>) {
        let tab_key = active_tab_key(&rt.state);
        let tab_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(tab_key.as_str()))
            .unwrap_or_else(|| panic!("missing {tab_key}"))
            .rect;
        let close_label = strings(rt.state.appearance.language).close_tab;
        let btn = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.role == "button"
                    && e.label.as_deref() == Some(close_label)
                    && e.rect[0] >= tab_rect[0]
                    && e.rect[0] + e.rect[2] <= tab_rect[0] + tab_rect[2] + 0.5
            })
            .expect("active tab close button mounted");
        let x = btn.rect[0] + btn.rect[2] * 0.5;
        let y = btn.rect[1] + btn.rect[3] * 0.5;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn temp_markdown(name: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("mdx-{name}-{}.md", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn the_document_viewer_is_mounted() {
        let rt = runtime();
        assert!(rt.find("tab-strip").is_some());
        assert!(rt.find(&active_tab_key(&rt.state)).is_some());
        assert!(rt.find("new-tab-button").is_some());
        assert!(rt.find("settings-button").is_some());
        assert!(rt.find("outline-toggle").is_some());
        assert!(rt.find("mode-toggle").is_some());
        assert!(rt.find("theme-switch").is_none());
        assert!(rt.find("document-toolbar").is_none());
        assert!(rt.find("markdown-preview").is_some());
        assert!(rt.find("open-button").is_none());
    }

    #[test]
    fn source_mode_edits_the_same_document_shown_in_preview() {
        let mut rt = runtime();
        click(&mut rt, "mode-toggle");
        assert!(rt.find("source-editor").is_some());

        rt.update(|s, _| open_document_mut(s).edit.focused = true);
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Text("## Added live".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        click(&mut rt, "mode-toggle");

        assert!(open_document(&rt.state).edit.text.is_empty());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .ends_with("## Added live")
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("Added live"))),
            "the inserted heading reached the rendered preview"
        );
    }

    #[test]
    fn the_outline_lists_headings_outside_code_fences() {
        let source = "# One\n\n```md\n# Not a heading\n```\n\n## Two ##\n";
        let found = headings(source);
        assert_eq!(
            found
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "One"), (2, "Two")]
        );

        let mut rt = runtime();
        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("环境变量")),
            "the sample heading is visible in the outline"
        );
    }

    #[test]
    fn code_blocks_copy_and_expand() {
        let mut rt = runtime();
        assert!(rt.find("copy-code-0").is_some());
        assert!(rt.find("expand-code-0").is_some());

        rt.update(|_, tx| tx.scroll_key_to("copy-code-0", 120.0));
        rt.frame(1.0 / 60.0);
        click(&mut rt, "copy-code-0");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("已复制")),
            "copying a block gives visible feedback"
        );

        let collapsed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("code-frame-0"))
            .unwrap()
            .rect[3];
        let first_code_id = open_document(&rt.state).blocks.first_code_id().unwrap();
        click(&mut rt, "expand-code-0");
        assert!(
            open_document(&rt.state)
                .expanded_code
                .contains(&first_code_id)
        );
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let expanded = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("code-frame-0"))
            .unwrap()
            .rect[3];
        assert!(
            expanded > collapsed + 50.0,
            "expanded height {expanded} should exceed collapsed height {collapsed}"
        );
    }

    #[test]
    fn the_outline_shortcut_returns_from_source_to_preview() {
        let mut rt = runtime();
        click(&mut rt, "mode-toggle");
        assert!(rt.find("source-editor").is_some());
        click(&mut rt, "outline-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);
        assert!(open_document(&rt.state).outline_open);
        assert!(rt.find("outline-panel").is_some());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn the_tab_close_control_works_from_the_keyboard() {
        let mut rt = runtime();
        let tab_key = active_tab_key(&rt.state);
        rt.update(move |_, tx| tx.focus(tab_key, true));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        assert!(rt.find("empty-state").is_some());
        assert!(rt.state.active_document().is_none());
    }

    #[test]
    fn closing_the_tab_shows_the_empty_state_and_opening_restores_the_document() {
        let path = temp_markdown("reopen", "# Reopened\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        assert!(rt.state.active_document().is_none());
        assert!(rt.find("mode-toggle").is_none());
        assert!(rt.find("outline-toggle").is_none());
        assert!(rt.find("markdown-preview").is_none());
        assert!(rt.find("empty-toolbar").is_none());
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("open-button").is_some());
        assert!(rt.find("new-document").is_some());
        assert!(rt.find("open-sample").is_none());
        assert!(rt.find("theme-switch").is_none());
        assert!(rt.find("document-toolbar").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("打开文件")),
            "the empty state offers one labelled open action"
        );

        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("empty-state").is_none());
        assert!(rt.state.active_document().is_some());
        assert!(rt.find("markdown-preview").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("Reopened"))),
            "the reopened document is rendered"
        );
    }

    #[test]
    fn the_empty_state_open_target_is_large_and_keyboard_operable() {
        let path = temp_markdown("empty-open", "# Opened from the empty state\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        let target = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("open-button"))
            .expect("the empty state open target is mounted");
        assert_eq!(target.role, "button");
        assert_eq!(target.label.as_deref(), Some("打开文件"));
        assert!(target.focusable);
        assert!(
            (250.0..=270.0).contains(&target.rect[2]),
            "open target width {} stays in the intended range",
            target.rect[2]
        );
        assert!(
            (38.0..=44.0).contains(&target.rect[3]),
            "open target height {} stays in the intended range",
            target.rect[3]
        );
        assert!(rt.find("new-document").is_some());
        assert!(rt.find("open-sample").is_none());

        rt.update(|_, tx| tx.focus("open-button", true));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.file_dialog().is_some(),
            "keyboard activation requests the open-file dialog"
        );

        rt.resolve_file_dialog(Some(path.clone())).unwrap();
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();
        assert!(rt.find("empty-state").is_none());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn new_document_from_empty_state_clears_errors() {
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        rt.update(|s, _| s.error = Some("之前的错误".into()));
        rt.frame(0.0);
        assert!(rt.find("error-bar").is_some());

        click(&mut rt, "new-document");

        assert_eq!(open_document(&rt.state).edit.text, "");
        assert_eq!(open_document(&rt.state).path(), None);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert_eq!(rt.state.error, None);
        assert!(rt.find("error-bar").is_none());
        assert!(rt.find("empty-state").is_none());
        assert!(rt.find("source-editor").is_some());
    }

    #[test]
    fn file_dialog_errors_are_shown_in_the_error_bar() {
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        rt.update(|s, _| {
            open_dialog_result(s, Err(rune::FileDialogError("dialog unavailable".into())));
        });
        rt.frame(0.0);

        assert!(rt.find("error-bar").is_some());
        assert!(
            rt.elements().iter().any(|e| e
                .text
                .as_deref()
                .is_some_and(|t| t.contains("无法打开文件对话框"))),
            "the dialog failure is visible"
        );
        assert!(rt.find("empty-state").is_some());
        assert!(rt.state.active_document().is_none());
    }

    #[test]
    fn a_failed_open_in_the_empty_state_shows_an_error_without_a_document() {
        let path =
            std::env::temp_dir().join(format!("mdx-empty-missing-{}.md", std::process::id()));
        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        assert!(rt.find("error-bar").is_some());
        assert!(rt.find("empty-state").is_some());
        assert!(rt.state.active_document().is_none());
        assert!(rt.find("markdown-preview").is_none());
    }

    #[test]
    fn source_copy_and_expansion_state_do_not_leak_into_the_next_document() {
        let mut fixture = String::from("# Reopened\n\n```rust\n");
        for i in 0..15 {
            fixture.push_str(&format!("println!(\"{i}\");\n"));
        }
        fixture.push_str("```\n");
        let path = temp_markdown("state-reset", &fixture);

        let mut rt = runtime();
        rt.update(|_, tx| tx.scroll_key_to("copy-code-0", 120.0));
        rt.frame(1.0 / 60.0);
        click(&mut rt, "copy-code-0");
        click(&mut rt, "expand-code-0");
        click(&mut rt, "mode-toggle");
        assert!(rt.find("source-editor").is_some());

        close_active_tab_button(&mut rt);
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("source-editor").is_none());
        assert!(rt.find("markdown-preview").is_some());
        assert!(rt.find("expand-code-0").is_some());
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.starts_with("展开 "))),
            "the reopened document starts with its code block collapsed"
        );
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("已复制")),
            "the reopened document does not keep copy feedback"
        );
    }

    #[test]
    fn outline_state_does_not_leak_into_the_next_document() {
        let path = temp_markdown("outline-reset", "# Reopened\n");
        let mut rt = runtime();
        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());

        close_active_tab_button(&mut rt);
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("markdown-preview").is_some());
        assert!(rt.find("outline-toggle").is_some());
        assert!(rt.find("outline-panel").is_none());
    }

    #[test]
    fn dropping_a_file_on_the_empty_state_opens_it() {
        let path = temp_markdown("empty-drop", "# Dropped\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());

        rt.drop_files(vec![path.clone()], Some((500.0, 360.0)));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("empty-state").is_none());
        assert!(rt.state.active_document().is_some());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn clicking_the_empty_state_open_button_requests_the_file_dialog() {
        let path = temp_markdown("empty-click-open", "# Clicked open\n");
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());

        click(&mut rt, "open-button");
        assert!(
            rt.file_dialog().is_some(),
            "clicking the empty state open button requests the file dialog"
        );

        rt.resolve_file_dialog(Some(path.clone())).unwrap();
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();
        assert!(rt.find("empty-state").is_none());
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn open_button_only_appears_in_empty_tabs() {
        let mut rt = runtime();
        assert!(rt.find("open-button").is_none());

        click(&mut rt, "new-tab-button");
        assert!(rt.find("empty-state").is_some());
        assert!(
            rt.find("open-button").is_some(),
            "new empty tab shows open-button"
        );

        click(&mut rt, "open-button");
        assert!(
            rt.file_dialog().is_some(),
            "clicking open-button in a new empty tab requests the file dialog"
        );
        rt.resolve_file_dialog(None).unwrap();
        rt.frame(0.0);
        assert!(rt.find("empty-state").is_some());
    }

    #[test]
    fn new_document_opens_an_untitled_source_editor() {
        let mut rt = runtime();
        close_active_tab_button(&mut rt);
        click(&mut rt, "new-document");

        let document = open_document(&rt.state);
        assert_eq!(document.title(Language::Zh), "未命名.md");
        assert_eq!(document.mode, DocumentMode::Source);
        assert_eq!(document.path(), None);
        assert!(rt.find("source-editor").is_some());
        assert!(rt.find("empty-state").is_none());
    }

    #[test]
    fn recent_files_appear_in_empty_state_and_reopen_on_click() {
        let path = temp_markdown("recent-open", "# Recent doc\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        close_active_tab_button(&mut rt);
        close_active_tab_button(&mut rt);

        assert!(rt.find("recent-files").is_some());
        assert!(rt.find("recent-0").is_some());

        click(&mut rt, "recent-0");
        std::fs::remove_file(&path).unwrap();

        assert!(rt.find("empty-state").is_none());
        assert_eq!(open_document(&rt.state).path(), Some(path.as_path()));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.contains("Recent doc"))),
            "clicking a recent row reopens that file"
        );
    }

    #[test]
    fn shortcuts_open_new_and_close_documents() {
        let mut rt = runtime();
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("w".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.find("empty-state").is_some());

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("n".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).title(Language::Zh), "未命名.md");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("o".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.file_dialog().is_some());
        rt.resolve_file_dialog(None).unwrap();
    }

    #[test]
    fn load_file_replaces_the_document_and_records_the_source() {
        let path = std::env::temp_dir().join(format!("mdx-load-{}.md", std::process::id()));
        std::fs::write(&path, "# Loaded\n").unwrap();
        let mut s = State::default();
        load_file(&mut s, &path);
        std::fs::remove_file(&path).unwrap();

        let document = open_document(&s);
        assert_eq!(document.markdown_text(), "# Loaded\n");
        assert_eq!(document.path(), Some(path.as_path()));
        assert_eq!(s.error, None);
        assert_eq!(document.mode, DocumentMode::Preview);
    }

    #[test]
    fn load_file_errors_are_kept_without_losing_the_document() {
        let path = std::env::temp_dir().join(format!("mdx-missing-{}.md", std::process::id()));
        let mut s = State::default();
        open_blank_document(&mut s);
        let before = open_document(&s).markdown_text();
        load_file(&mut s, &path);
        let document = open_document(&s);
        assert_eq!(document.markdown_text(), before);
        assert_eq!(document.path(), None);
        assert!(s.error.as_deref().is_some_and(|e| e.contains("无法读取")));
    }

    #[test]
    fn heading_keys_use_rendered_text_and_survive_insertions() {
        let first = headings("# Intro\n\n## Target **Section** with `code`\n");
        let second = headings(
            "# Intro\n\nInserted paragraphs before the target.\n\n## Target **Section** with `code`\n",
        );
        assert_eq!(first[1].text, "Target Section with code");
        assert_eq!(first[1].key, second[1].key);
        assert_ne!(first[1].offset, second[1].offset);

        let repeated = headings("# Same\n\n# Same\n");
        assert_ne!(repeated[0].key, repeated[1].key);
    }

    #[test]
    fn fenced_code_does_not_create_outline_entries() {
        let source = "# Real\n\n````md\n# hidden\n```\n# still hidden\n````\n\n~~~~\n## hidden too\n~~~~\n\n## Visible\n";
        assert_eq!(
            headings(source)
                .iter()
                .map(|h| h.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Real", "Visible"]
        );
    }

    #[test]
    fn setext_headings_use_rendered_inline_text() {
        let found = headings(concat!(
            "Title *em*\n=====\n\n",
            "Multi **bold**\nline `code`\n-----\n\n",
            "Hard break  \nline\n=====\n"
        ));
        assert_eq!(
            found
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (1, "Title em"),
                (2, "Multi bold line code"),
                (1, "Hard break\nline")
            ]
        );
    }

    #[test]
    fn nested_and_empty_headings_are_not_outline_entries() {
        let source = "# Root\n\n#\n\n> # Quote\n> Quote setext\n> ============\n\n- # List\n\n  ## Indented list\n\n## After\n";
        assert_eq!(
            headings(source)
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "Root"), (2, "After")]
        );
    }

    fn assert_outline_row_scrolls(target_block: &str) {
        let mut document = String::from("# Top\n\n");
        for i in 0..80 {
            document.push_str(&format!(
                "Filler paragraph {i} with enough words to take vertical space.\n\n"
            ));
        }
        document.push_str(target_block);
        for i in 0..40 {
            document.push_str(&format!(
                "Trailing paragraph {i} keeps enough content below the target.\n\n"
            ));
        }
        let heading = headings(&document)
            .into_iter()
            .find(|h| h.text == "Target Section")
            .unwrap();

        let mut rt = runtime();
        rt.update(move |s, _| {
            let doc = open_document_mut(s);
            doc.blocks = BlockStore::from_markdown(document, &mut doc.next_block_id);
            doc.refresh_block_metadata();
        });
        rt.frame(0.0);
        click(&mut rt, "outline-toggle");
        click(&mut rt, &format!("outline-row-{}", heading.key));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        let y = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(heading.key.as_str()))
            .unwrap_or_else(|| panic!("heading key {} is not mounted", heading.key))
            .rect[1];
        assert!(y < 180.0, "target heading should move near the top, y={y}");
    }

    #[test]
    fn clicking_an_outline_row_scrolls_to_its_heading() {
        assert_outline_row_scrolls("  ## Target **Section**\n\n");
    }

    #[test]
    fn clicking_a_setext_outline_row_scrolls_to_its_heading() {
        assert_outline_row_scrolls("Target **Section**\n-----\n\n");
    }

    #[test]
    fn settings_dialog_opens_from_button_and_shortcut_and_closes() {
        let mut rt = runtime();
        assert!(rt.find("settings-panel").is_none());

        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_some());
        assert!(rt.find("settings-nav-appearance").is_some());
        assert!(rt.find("theme-card-light").is_some());
        assert!(rt.find("theme-card-dark").is_some());
        assert!(rt.find("theme-system").is_some());
        assert!(rt.find("code-font-picker-trigger").is_some());
        assert!(rt.find("base-font-picker-trigger").is_some());

        click(&mut rt, "settings-close");
        assert!(rt.find("settings-panel").is_none());

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text(",".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.find("settings-panel").is_some());

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-panel").is_none());

        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());
        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_some());

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text(",".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.find("settings-panel").is_none());
    }

    struct StubDefaultEditor {
        status: std::sync::Mutex<default_editor::DefaultEditorStatus>,
        result: std::sync::Mutex<Result<default_editor::SetDefaultOutcome, String>>,
    }

    struct StubDefaultEditorBackend(Arc<StubDefaultEditor>);

    impl StubDefaultEditor {
        fn new(
            status: default_editor::DefaultEditorStatus,
            result: Result<default_editor::SetDefaultOutcome, String>,
        ) -> Arc<Self> {
            Arc::new(Self {
                status: std::sync::Mutex::new(status),
                result: std::sync::Mutex::new(result),
            })
        }
    }

    impl default_editor::DefaultEditorBackend for StubDefaultEditorBackend {
        fn status(&self) -> default_editor::DefaultEditorStatus {
            *self.0.status.lock().unwrap()
        }

        fn set_as_default(&self) -> Result<default_editor::SetDefaultOutcome, String> {
            let res = self.0.result.lock().unwrap().clone();
            if matches!(res, Ok(default_editor::SetDefaultOutcome::SetImmediately)) {
                *self.0.status.lock().unwrap() = default_editor::DefaultEditorStatus::Default;
            }
            res
        }
    }

    #[test]
    fn settings_general_section_switches_and_sets_default_md_editor_immediately() {
        let stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Ok(default_editor::SetDefaultOutcome::SetImmediately),
        );
        for (vp, scale) in [(DEFAULT_WINDOW_SIZE, 1.0), (MIN_WINDOW_SIZE, 1.25)] {
            let env = Env {
                system_dark: false,
                scale,
            };
            let mut rt = Runtime::new(State::default(), view, vp, env);
            rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
            let backend_stub = Arc::clone(&stub);
            *backend_stub.status.lock().unwrap() = default_editor::DefaultEditorStatus::NotDefault;
            rt.update(move |s, _| {
                s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
            });
            rt.frame(0.0);

            click(&mut rt, "settings-button");
            assert!(rt.find("settings-nav-general").is_some());
            click(&mut rt, "settings-nav-general");
            assert!(rt.find("setting-default-editor").is_some());
            let btn = element_info(&rt, "set-default-md-editor");
            assert_in_viewport(&btn, vp);
            for el in rt.elements() {
                if el.path.contains("settings-panel") && !el.truncate && el.text.is_some() {
                    assert!(
                        !el.text_cut,
                        "general settings text {:?} unexpectedly cut at {vp:?}@{scale}",
                        el.text
                    );
                }
            }

            click(&mut rt, "set-default-md-editor");
            assert!(rt.find("set-default-md-editor").is_none());
            assert!(rt.find("default-md-editor-status").is_some());
            assert!(rt.find("default-md-editor-feedback").is_none());
            let status_has_zh = rt.elements().into_iter().any(|el| {
                el.path.contains("default-md-editor-status")
                    && el.text.as_deref() == Some("已是默认")
            });
            assert!(status_has_zh, "expected ZH active default status text");

            rt.update(|s, _| s.appearance.language = Language::En);
            rt.frame(0.0);
            let status_has_en = rt.elements().into_iter().any(|el| {
                el.path.contains("default-md-editor-status")
                    && el.text.as_deref() == Some("Default")
            });
            assert!(status_has_en, "expected EN active default status text");
        }
    }

    #[test]
    fn settings_default_md_editor_opens_system_settings_and_refreshes_on_focus() {
        let stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Ok(default_editor::SetDefaultOutcome::OpenedSystemSettings),
        );
        let mut rt = runtime();
        let backend_stub = Arc::clone(&stub);
        rt.update(move |s, _| {
            s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        click(&mut rt, "set-default-md-editor");

        assert!(rt.find("set-default-md-editor").is_some());
        let feedback = element_info(&rt, "default-md-editor-feedback");
        assert_eq!(
            feedback.text.as_deref(),
            Some(strings(Language::Zh).default_md_editor_opened_settings)
        );

        *stub.status.lock().unwrap() = default_editor::DefaultEditorStatus::Default;
        rt.update(|s, _| s.refresh_default_editor_status());
        rt.frame(0.0);

        assert!(rt.find("set-default-md-editor").is_none());
        assert!(rt.find("default-md-editor-status").is_some());
        assert!(rt.find("default-md-editor-feedback").is_none());
    }

    #[test]
    fn settings_default_md_editor_handles_error_and_unsupported_states() {
        let stub = StubDefaultEditor::new(
            default_editor::DefaultEditorStatus::NotDefault,
            Err("access denied".to_owned()),
        );
        let mut rt = runtime();
        let backend_stub = Arc::clone(&stub);
        rt.update(move |s, _| {
            s.default_editor_backend = Arc::new(StubDefaultEditorBackend(backend_stub));
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "settings-nav-general");
        click(&mut rt, "set-default-md-editor");

        assert!(rt.find("set-default-md-editor").is_some());
        let feedback = element_info(&rt, "default-md-editor-feedback");
        assert_eq!(
            feedback.text.as_deref(),
            Some("无法设为默认编辑器：access denied")
        );

        *stub.status.lock().unwrap() = default_editor::DefaultEditorStatus::Unsupported;
        rt.update(|s, _| s.refresh_default_editor_status());
        rt.frame(0.0);

        assert!(rt.find("set-default-md-editor").is_none());
        let status = element_info(&rt, "default-md-editor-status");
        assert_eq!(
            status.text.as_deref(),
            Some(strings(Language::Zh).default_md_editor_unsupported)
        );
    }

    #[test]
    fn settings_switches_light_dark_and_system_themes() {
        for system_dark in [true, false] {
            let env = Env {
                system_dark,
                scale: 2.0,
            };
            let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
            rt.frame(0.0);

            click(&mut rt, "settings-button");
            let k_light = kit(false);
            assert_eq!(rt.state.appearance.theme, Theme::Light);
            assert!(rt.find("theme-card-light-check").is_some());
            assert!(rt.find("theme-card-dark-check").is_none());
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_light.c.border_focus)),
                "light card must use focus border when Light is selected"
            );
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_light.c.border_base)),
                "dark card must use base border when Light is selected"
            );

            click(&mut rt, "theme-card-dark");
            let k_dark = kit(true);
            assert_eq!(rt.state.appearance.theme, Theme::Dark);
            assert!(rt.find("theme-card-light-check").is_none());
            assert!(rt.find("theme-card-dark-check").is_some());
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_dark.c.border_focus)),
                "dark card must use focus border when Dark is selected"
            );
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_dark.c.border_base)),
                "light card must use base border when Dark is selected"
            );

            click(&mut rt, "theme-card-light");
            let k_explicit_light = kit(false);
            assert_eq!(rt.state.appearance.theme, Theme::Light);
            assert!(rt.find("theme-card-light-check").is_some());
            assert!(rt.find("theme-card-dark-check").is_none());
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_explicit_light.c.border_focus))
            );
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_explicit_light.c.border_base))
            );

            click(&mut rt, "theme-system");
            let k_sys = kit(system_dark);
            assert_eq!(rt.state.appearance.theme, Theme::System);
            assert!(rt.state.appearance.theme.is_dark(true));
            assert!(!rt.state.appearance.theme.is_dark(false));
            assert!(rt.find("theme-card-light-check").is_none());
            assert!(rt.find("theme-card-dark-check").is_none());
            assert!(
                element_info(&rt, "theme-card-light")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_sys.c.border_base)),
                "light card must not show focus border in System mode"
            );
            assert!(
                element_info(&rt, "theme-card-dark")
                    .border_color
                    .is_some_and(|c| colors_close(c, k_sys.c.border_base)),
                "dark card must not show focus border in System mode"
            );

            click(&mut rt, "theme-system");
            if system_dark {
                assert_eq!(rt.state.appearance.theme, Theme::Dark);
                assert!(rt.find("theme-card-light-check").is_none());
                assert!(rt.find("theme-card-dark-check").is_some());
            } else {
                assert_eq!(rt.state.appearance.theme, Theme::Light);
                assert!(rt.find("theme-card-light-check").is_some());
                assert!(rt.find("theme-card-dark-check").is_none());
            }
        }
    }

    #[test]
    fn key_capture_dispatch_routes_shortcuts_and_focused_input_consistently() {
        let mut rt = runtime();
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text(",".into()),
                mods: cmd_mods,
            },
        ));
        assert!(rt.find("settings-panel").is_some());

        dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        assert!(rt.find("settings-panel").is_none());

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            },
        ));
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(rt.find("source-editor").is_some());

        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            },
        ));
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);

        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{para_id}"));
        let before_len = open_document(&rt.state)
            .blocks
            .with_block(1, open_document(&rt.state).focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => edit.text.len(),
                _ => 0,
            })
            .unwrap();
        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("Z".into()),
                mods: Mods::default(),
            },
        ));
        let after_len = open_document(&rt.state)
            .blocks
            .with_block(1, open_document(&rt.state).focused_block, |b| match b {
                EditorBlock::Rich { edit, .. } => edit.text.len(),
                _ => 0,
            })
            .unwrap();
        assert_eq!(after_len, before_len + 1);

        assert!(!dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        ));
        assert!(open_document(&rt.state).focused_block.is_none());
    }

    #[test]
    fn core_scenes_satisfy_theme_contrast_and_viewport_invariants() {
        for (vp, scale) in [
            (DEFAULT_WINDOW_SIZE, 2.0),
            (MIN_WINDOW_SIZE, 1.0),
            ((960.0, 640.0), 1.25),
        ] {
            let env = Env {
                system_dark: false,
                scale,
            };
            let mut rt = Runtime::new(State::default(), view, vp, env);
            rt.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
            rt.frame(0.0);

            assert_in_viewport(&element_info(&rt, "settings-button"), vp);
            assert_in_viewport(&element_info(&rt, "new-tab-button"), vp);
            assert_in_viewport(&element_info(&rt, "open-button"), vp);
            assert_in_viewport(&element_info(&rt, "new-document"), vp);
            for el in rt.elements() {
                if !el.truncate && el.text.is_some() {
                    assert!(
                        !el.text_cut,
                        "empty state text {:?} unexpectedly cut at {vp:?}@{scale}",
                        el.text
                    );
                }
            }

            rt.update(|s, _| {
                s.open_document_in_tab(OpenDocument::file(
                    TEST_SAMPLE.to_owned(),
                    PathBuf::from("README.md"),
                ));
            });
            rt.frame(0.0);
            let light_page_fill = element_info(&rt, "content-pane").fill;
            assert!(colors_close(light_page_fill, kit(false).c.page));
            assert_in_viewport(&element_info(&rt, "settings-button"), vp);
            assert_in_viewport(&element_info(&rt, "mode-toggle"), vp);
            assert_in_viewport(&element_info(&rt, "outline-toggle"), vp);

            rt.update(|s, _| s.appearance.theme = Theme::Dark);
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
            let dark_page_fill = element_info(&rt, "content-pane").fill;
            assert!(colors_close(dark_page_fill, kit(true).c.page));
            assert!(
                !colors_close(light_page_fill, dark_page_fill),
                "dark theme must change page background fill"
            );
            let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
            let para_info = element_info(&rt, &format!("rich-block-{para_id}"));
            if let Some(tc) = para_info.text_color {
                assert!(
                    !colors_close(tc, dark_page_fill),
                    "dark mode paragraph text color must contrast with page fill"
                );
            }

            click(&mut rt, "outline-toggle");
            assert_in_viewport(&element_info(&rt, "outline-panel"), vp);
            assert_in_viewport(&element_info(&rt, "mode-toggle"), vp);

            click(&mut rt, "mode-toggle");
            assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
            assert_in_viewport(&element_info(&rt, "source-editor"), vp);

            click(&mut rt, "settings-button");
            let settings_panel = element_info(&rt, "settings-panel");
            assert_in_viewport(&settings_panel, vp);
            assert!(colors_close(settings_panel.fill, kit(true).c.bg_base));
            for el in rt.elements() {
                if el.path.contains("settings-panel") && !el.truncate && el.text.is_some() {
                    assert!(
                        !el.text_cut,
                        "settings text {:?} unexpectedly cut at {vp:?}@{scale}",
                        el.text
                    );
                }
            }
        }
    }

    #[test]
    fn settings_font_pickers_update_font_families_and_escape_closes_picker_first() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");

        click(&mut rt, "code-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );

        let first_code_font = rune::text::installed_families()
            .iter()
            .find(|f| f.monospace() && !f.name().trim().is_empty())
            .or_else(|| {
                rune::text::installed_families()
                    .iter()
                    .find(|f| !f.name().trim().is_empty())
            })
            .map(|f| f.name().to_owned());

        if let Some(font_name) = first_code_font {
            let opt_key = format!("code-font-picker-option-{font_name}");
            assert!(
                rt.find(&opt_key).is_some(),
                "expected option {opt_key} to be mounted in open code font picker"
            );
            click(&mut rt, &opt_key);
            assert_eq!(
                rt.state.appearance.code_font.as_deref(),
                Some(font_name.as_str())
            );
            assert!(rt.text.families().1.contains(&font_name));
        }

        click(&mut rt, "code-font-picker-trigger");
        let bundled_code_key = format!("code-font-picker-option-{}", settings::BUNDLED_CODE_FONT);
        assert!(
            rt.find(&bundled_code_key).is_some(),
            "expected bundled code font option {bundled_code_key} to be mounted"
        );
        click(&mut rt, &bundled_code_key);
        assert_eq!(
            rt.state.appearance.code_font.as_deref(),
            Some(settings::BUNDLED_CODE_FONT)
        );
        assert!(rt.text.families().1.contains(settings::BUNDLED_CODE_FONT));

        let first_base_font = rune::text::installed_families()
            .iter()
            .find(|f| !f.monospace() && !f.name().trim().is_empty())
            .or_else(|| {
                rune::text::installed_families()
                    .iter()
                    .find(|f| !f.name().trim().is_empty())
            })
            .map(|f| f.name().to_owned());

        click(&mut rt, "base-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .base_font_picker
                .is_open()
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state
                .settings
                .as_ref()
                .expect("settings remain open after closing picker")
                .base_font_picker
                .is_open()
        );
        assert!(rt.find("settings-panel").is_some());

        click(&mut rt, "base-font-picker-trigger");
        let bundled_base_key = format!(
            "base-font-picker-option-{}",
            settings::BUNDLED_BASE_LATIN_FONT
        );
        assert!(
            rt.find(&bundled_base_key).is_some(),
            "expected bundled base font option {bundled_base_key} to be mounted"
        );
        click(&mut rt, &bundled_base_key);
        assert_eq!(
            rt.state.appearance.base_font.as_deref(),
            Some(settings::BUNDLED_BASE_LATIN_FONT)
        );
        assert!(
            rt.text
                .families()
                .0
                .contains(settings::BUNDLED_BASE_LATIN_FONT)
        );

        if let Some(font_name) = first_base_font {
            click(&mut rt, "base-font-picker-trigger");
            let opt_key = format!("base-font-picker-option-{font_name}");
            assert!(
                rt.find(&opt_key).is_some(),
                "expected option {opt_key} to be mounted in open base font picker"
            );
            click(&mut rt, &opt_key);
            assert_eq!(
                rt.state.appearance.base_font.as_deref(),
                Some(font_name.as_str())
            );
            assert!(rt.text.families().0.contains(&font_name));
        }

        click(&mut rt, "base-font-picker-trigger");
        click(&mut rt, "base-font-picker-option-");
        assert_eq!(rt.state.appearance.base_font, None);

        click(&mut rt, "code-font-picker-trigger");
        click(&mut rt, "code-font-picker-option-");
        assert_eq!(rt.state.appearance.code_font, None);
        assert_eq!(
            rt.text.families(),
            (settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT)
        );

        rt.update(|_, tx| {
            tx.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        });
        rt.frame(0.0);
    }

    #[test]
    fn bundled_default_font_stack_shapes_and_measures_latin_cjk_and_code() {
        settings::register_bundled_fonts();
        let mut text = rune::text::TextSystem::new(
            &[],
            (settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT),
        );

        assert_eq!(
            text.resolved_family(rune::Family::Sans).as_deref(),
            Some(settings::BUNDLED_BASE_LATIN_FONT)
        );
        assert_eq!(
            text.resolved_family(rune::Family::Mono).as_deref(),
            Some(settings::BUNDLED_CODE_FONT)
        );

        let sans_style = TextStyle::new(14.0, 400.0);
        let mono_style = TextStyle::new(12.5, 400.0).family(rune::Family::Mono);

        let latin_layout = text.layout_live("Hello macOS", sans_style, 2.0);
        let cjk_layout = text.layout_live("你好鸿蒙字体", sans_style, 2.0);
        let code_layout = text.layout_live("let x = 42;", mono_style, 2.0);

        assert_eq!(
            rune::text::resolved_family_of(&rune::text::TextLayout::Single(latin_layout))
                .as_deref(),
            Some(settings::BUNDLED_BASE_LATIN_FONT)
        );
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        assert!(
            rune::text::resolved_family_of(&rune::text::TextLayout::Single(cjk_layout)).is_some(),
            "expected system CJK fallback font on Windows/macOS"
        );
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = cjk_layout;
        assert_eq!(
            rune::text::resolved_family_of(&rune::text::TextLayout::Single(code_layout)).as_deref(),
            Some(settings::BUNDLED_CODE_FONT)
        );

        let (latin_w, latin_h, cjk_w, cjk_h, code_w, code_h) = rune::text::lend(&mut text, || {
            let (lw, lh) = rune::text::measure("Hello macOS", &[], sans_style, None);
            let (cw, ch) = rune::text::measure("你好鸿蒙字体", &[], sans_style, None);
            let (mw, mh) = rune::text::measure("let x = 42;", &[], mono_style, None);
            (lw, lh, cw, ch, mw, mh)
        });
        assert!(latin_w > 0.0 && latin_h > 0.0);
        assert!(cjk_w > 0.0 && cjk_h > 0.0);
        assert!(code_w > 0.0 && code_h > 0.0);
    }

    #[test]
    fn settings_font_picker_closes_on_outside_clicks_without_leaking_or_closing_dialog() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");
        click(&mut rt, "theme-card-dark");
        assert_eq!(rt.state.appearance.theme, Theme::Dark);

        // 1. Clicking inside the dialog outside the open picker closes only the picker
        //    and does not activate the underlying control.
        click(&mut rt, "code-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );
        click(&mut rt, "theme-card-light");
        assert!(
            !rt.state
                .settings
                .as_ref()
                .expect("settings remain open")
                .code_font_picker
                .is_open()
        );
        assert!(rt.find("settings-panel").is_some());
        assert_eq!(
            rt.state.appearance.theme,
            Theme::Dark,
            "outside click must not pass through to theme-card-light"
        );

        // 2. Clicking the other font trigger while one picker is open closes the first
        //    without opening both simultaneously.
        click(&mut rt, "code-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );
        click(&mut rt, "base-font-picker-trigger");
        let dialog = rt.state.settings.as_ref().expect("settings remain open");
        assert!(!dialog.code_font_picker.is_open());
        assert!(!dialog.base_font_picker.is_open());

        // 3. Clicking the outer window backdrop closes only the open picker first,
        //    then a second outer click closes the settings dialog.
        click(&mut rt, "code-font-picker-trigger");
        assert!(
            rt.state
                .settings
                .as_ref()
                .expect("settings open")
                .code_font_picker
                .is_open()
        );
        rt.pointer_down(10.0, 10.0);
        rt.pointer_up(10.0, 10.0);
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state
                .settings
                .as_ref()
                .expect("settings remain open after first backdrop click")
                .code_font_picker
                .is_open()
        );
        assert!(rt.find("settings-panel").is_some());

        rt.pointer_down(10.0, 10.0);
        rt.pointer_up(10.0, 10.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-panel").is_none());
    }

    #[test]
    fn settings_modal_font_picker_supports_typing_filter_and_selection() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");
        click(&mut rt, "code-font-picker-trigger");

        let target_font = rune::text::installed_families()
            .iter()
            .find(|f| f.monospace() && !f.name().trim().is_empty())
            .or_else(|| {
                rune::text::installed_families()
                    .iter()
                    .find(|f| !f.name().trim().is_empty())
            })
            .map(|f| f.name().to_owned());

        if let Some(font_name) = target_font {
            let prefix: String = font_name.chars().take(4).collect();
            rt.key(KeyEvent {
                key: Key::Text(prefix),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);

            let opt_key = format!("code-font-picker-option-{font_name}");
            assert!(
                rt.find(&opt_key).is_some(),
                "filtered option {opt_key} should be mounted"
            );
            click(&mut rt, &opt_key);
            assert_eq!(
                rt.state.appearance.code_font.as_deref(),
                Some(font_name.as_str())
            );
            assert!(rt.text.families().1.contains(&font_name));
        }

        rt.update(|s, tx| {
            s.appearance.code_font = None;
            s.appearance.base_font = None;
            tx.set_font_families(settings::DEFAULT_BASE_FONT, settings::DEFAULT_CODE_FONT);
        });
        rt.frame(0.0);
    }

    #[test]
    fn outline_toggle_floats_without_reserving_a_sidebar_column() {
        let mut rt = runtime();
        assert!(rt.find("outline-rail").is_none());

        let pane_closed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("content-pane"))
            .expect("content-pane mounted")
            .rect;
        assert_eq!(pane_closed[0], 0.0);
        assert_eq!(pane_closed[2], DEFAULT_WINDOW_WIDTH);

        let toggle_closed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("outline-toggle"))
            .expect("outline-toggle mounted")
            .rect;

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());

        let toggle_open = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("outline-toggle"))
            .expect("outline-toggle remains mounted")
            .rect;
        assert_eq!(
            (toggle_open[0], toggle_open[1]),
            (toggle_closed[0], toggle_closed[1])
        );
    }

    #[test]
    fn merged_titlebar_and_tab_bar_share_one_row_and_clear_window_controls() {
        let mut rt = runtime();
        let caption_width = Titlebar::CAPTION_BUTTON_WIDTH * 3.0;
        let mut insets = ChromeInsets::default();
        insets.trailing = caption_width;
        insets.height = TITLEBAR_HEIGHT;
        rt.set_chrome_insets(insets);
        rt.frame(0.0);

        let bar = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("tab-bar"))
            .expect("tab-bar mounted")
            .rect;
        assert_eq!(bar[1], 0.0);
        assert_eq!(bar[3], TITLEBAR_HEIGHT);

        let tab_key = active_tab_key(&rt.state);
        let tab = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(tab_key.as_str()))
            .expect("active tab mounted")
            .rect;
        assert!(tab[1] >= 0.0 && tab[1] + tab[3] <= TITLEBAR_HEIGHT);

        let new_tab = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("new-tab-button"))
            .expect("new-tab-button mounted")
            .rect;
        assert!(new_tab[1] >= 0.0 && new_tab[1] + new_tab[3] <= TITLEBAR_HEIGHT);
        assert!(new_tab[0] + new_tab[2] <= DEFAULT_WINDOW_WIDTH - caption_width);

        let drag_x = (new_tab[0] + new_tab[2] + (DEFAULT_WINDOW_WIDTH - caption_width)) * 0.5;
        let drag_y = TITLEBAR_HEIGHT * 0.5;
        rt.pointer_down(drag_x, drag_y);
        rt.pointer_move(drag_x + 12.0, drag_y);
        rt.pointer_up(drag_x + 12.0, drag_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.take_titlebar_action(), Some(TitlebarAction::Drag));

        let tab_text_x = tab[0] + 16.0;
        let tab_text_y = tab[1] + tab[3] * 0.5;
        rt.pointer_down(tab_text_x, tab_text_y);
        rt.pointer_up(tab_text_x, tab_text_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.take_titlebar_action(), None);
        assert!(rt.find(&tab_key).is_some());

        close_active_tab_button(&mut rt);
        assert_eq!(rt.take_titlebar_action(), None);
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("theme-switch").is_none());

        let empty_new_tab = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("new-tab-button"))
            .expect("missing new-tab-button in empty state")
            .rect;
        let empty_drag_x =
            (empty_new_tab[0] + empty_new_tab[2] + (DEFAULT_WINDOW_WIDTH - caption_width)) * 0.5;
        let empty_drag_y = TITLEBAR_HEIGHT * 0.5;
        rt.pointer_down(empty_drag_x, empty_drag_y);
        rt.pointer_move(empty_drag_x + 12.0, empty_drag_y);
        rt.pointer_up(empty_drag_x + 12.0, empty_drag_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.take_titlebar_action(), Some(TitlebarAction::Drag));
    }

    #[test]
    fn mode_toggle_floats_at_top_right_with_tooltip_and_toggles_source() {
        let mut rt = runtime();
        let preview_toggle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("mode-toggle"))
            .expect("mode-toggle mounted in preview");
        assert_eq!(preview_toggle.role, "button");
        assert_eq!(preview_toggle.label.as_deref(), Some("源码"));
        assert!(
            preview_toggle
                .help
                .as_deref()
                .is_some_and(|h| h.contains("源码"))
        );
        assert_eq!(
            preview_toggle.rect,
            [DEFAULT_WINDOW_WIDTH - 46.0, 49.0, 32.0, 32.0]
        );

        click(&mut rt, "mode-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        assert!(rt.find("source-editor").is_some());

        let source_toggle = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("mode-toggle"))
            .expect("mode-toggle mounted in source");
        assert_eq!(source_toggle.label.as_deref(), Some("预览"));
        assert!(
            source_toggle
                .help
                .as_deref()
                .is_some_and(|h| h.contains("预览"))
        );
        assert_eq!(
            source_toggle.rect,
            [DEFAULT_WINDOW_WIDTH - 46.0, 49.0, 32.0, 32.0]
        );

        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("/".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);
        assert!(rt.find("markdown-preview").is_some());
    }

    #[test]
    fn settings_gear_floats_at_bottom_left_in_document_and_empty_states() {
        let mut rt = runtime();
        let assert_bottom_left = |rt: &Runtime<State>| {
            let gear = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("settings-button"))
                .expect("settings-button mounted")
                .rect;
            assert_eq!(gear, [10.0, DEFAULT_WINDOW_HEIGHT - 42.0, 32.0, 32.0]);
        };

        assert_bottom_left(&rt);
        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert_bottom_left(&rt);

        close_active_tab_button(&mut rt);
        assert!(rt.find("empty-state").is_some());
        assert_bottom_left(&rt);

        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_some());
        click(&mut rt, "settings-button");
        assert!(rt.find("settings-panel").is_none());
    }

    #[test]
    fn tabs_support_new_switch_open_dedup_reorder_and_close() {
        let path_a = temp_markdown("tabs-a", "# Alpha\n");
        let path_b = temp_markdown("tabs-b", "# Beta\n");
        let mut rt = runtime();

        assert_eq!(rt.state.tabs.len(), 1);
        assert!(rt.find("open-button").is_none());

        click(&mut rt, "new-tab-button");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 1);
        assert!(rt.find("empty-state").is_some());
        assert!(rt.find("open-button").is_some());
        let sample_key = format!("t-{}", rt.state.tabs[0].key_id());
        assert!(rt.find(&sample_key).is_some());

        rt.update(|s, _| load_file(s, &path_a));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));
        assert!(rt.find("open-button").is_none());

        click(&mut rt, &sample_key);
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.active, 0);
        click(&mut rt, "mode-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);

        let key_a = format!("t-{}", rt.state.tabs[1].key_id());
        click(&mut rt, &key_a);
        assert_eq!(rt.state.active, 1);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Preview);

        rt.update(|s, _| load_file(s, &path_b));
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 3);
        assert_eq!(rt.state.active, 2);
        assert_eq!(open_document(&rt.state).path(), Some(path_b.as_path()));

        rt.update(|s, _| load_file(s, &path_a));
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 3);
        assert_eq!(rt.state.active, 1);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));

        rt.update(|s, _| {
            s.reorder_tab(TabReorder {
                id: s.tabs[1].key_id(),
                from: 1,
                to: 0,
            });
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 0);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));

        close_active_tab_button(&mut rt);
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 0);

        close_active_tab_button(&mut rt);
        assert_eq!(rt.state.tabs.len(), 1);
        close_active_tab_button(&mut rt);
        assert_eq!(rt.state.tabs.len(), 1);
        assert!(rt.state.tabs[0].is_empty());
        assert!(rt.find("open-button").is_some());

        let has_close_in_only_empty = rt
            .elements()
            .into_iter()
            .any(|e| e.role == "button" && e.label.as_deref() == Some("关闭标签页"));
        assert!(!has_close_in_only_empty);

        std::fs::remove_file(&path_a).unwrap();
        std::fs::remove_file(&path_b).unwrap();
    }

    #[test]
    fn tab_shortcuts_create_cycle_jump_and_close_tabs() {
        let path_b = temp_markdown("shortcut-tabs-b", "# Second\n");
        let mut rt = runtime();
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        let ctrl_mods = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let ctrl_shift_mods = Mods {
            ctrl: true,
            shift: true,
            ..Mods::default()
        };

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("t".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 1);

        rt.update(|s, _| load_file(s, &path_b));
        rt.frame(0.0);
        std::fs::remove_file(&path_b).unwrap();

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("1".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 0);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("9".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 1);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Tab,
                mods: ctrl_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 0);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Tab,
                mods: ctrl_shift_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.active, 1);

        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("w".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 1);
    }

    #[test]
    fn clicking_a_preview_block_edits_directly_without_modal_or_raw_markdown() {
        let mut rt = runtime();
        assert!(!open_document(&rt.state).is_dirty());
        assert!(rt.find("active-block-input").is_none());

        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        let para_key = format!("rich-block-{para_id}");
        click(&mut rt, &para_key);
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("（已就地编辑）".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(open_document(&rt.state).is_dirty());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("继续编辑。（已就地编辑）")
        );

        let doc = open_document(&rt.state);
        let fmt_para = (0..doc.blocks.len())
            .find_map(|i| {
                doc.blocks.with_block(i, None, |b| {
                    b.rich_edit()
                        .filter(|e| e.text.contains("段落支持"))
                        .map(|e| e.text.clone())
                })?
            })
            .expect("formatted paragraph");
        assert!(!fmt_para.contains("**"));
        assert!(!fmt_para.contains("`inline code`"));
    }

    #[test]
    fn clicking_a_code_block_opens_inline_code_editor_and_preserves_fences() {
        let mut rt = runtime();
        let (code_idx, code_id) = {
            let doc = open_document(&rt.state);
            (0..doc.blocks.len())
                .find(|&i| doc.blocks.is_code_at(i))
                .map(|i| (i, doc.blocks.id_at(i).unwrap()))
                .expect("sample has code block")
        };
        let block_key = format!("preview-block-{code_idx}");
        rt.update(|_, tx| tx.scroll_key_to(block_key.clone(), 140.0));
        rt.frame(1.0 / 60.0);

        click(&mut rt, &format!("code-block-{code_id}"));
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        assert!(rt.find("finish-code-edit").is_some());

        rt.key(KeyEvent {
            key: Key::Text("\n// inline edited".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        click(&mut rt, "finish-code-edit");

        assert!(rt.find(&format!("code-editor-{code_id}")).is_none());
        let text = open_document(&rt.state).markdown_text();
        assert!(text.contains("```rust\n"));
        assert!(text.contains("// inline edited\n```"));
    }

    #[test]
    fn clicking_a_task_checkbox_toggles_markdown_source_directly() {
        let path = temp_markdown(
            "task-toggle",
            "# Tasks\n\n- [ ] First task\n- [x] Done task\n",
        );
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        assert!(!open_document(&rt.state).is_dirty());
        let task_id = {
            let doc = open_document(&rt.state);
            (0..doc.blocks.len())
                .find_map(|i| {
                    doc.blocks.with_block(i, None, |b| match b {
                        EditorBlock::Rich {
                            id,
                            kind: RichBlockKind::Task { checked: false, .. },
                            ..
                        } => Some(*id),
                        _ => None,
                    })?
                })
                .expect("unchecked task")
        };
        click(&mut rt, &format!("task-check-{task_id}"));

        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("- [x] First task")
        );
        assert!(open_document(&rt.state).is_dirty());
    }

    #[test]
    fn ctrl_s_saves_file_and_clears_dirty_indicator_and_prompts_for_untitled() {
        let path = temp_markdown("save-test", "# Original\n\nBody text.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        let body_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{body_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text(" Updated".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(open_document(&rt.state).is_dirty());
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("s".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);

        assert!(!open_document(&rt.state).is_dirty());
        let disk = std::fs::read_to_string(&path).unwrap();
        assert_eq!(disk, "# Original\n\nBody text. Updated\n");
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "new-tab-button");
        click(&mut rt, "new-document");
        rt.update(|s, tx| {
            let ev = KeyEvent {
                key: Key::Text("s".into()),
                mods: cmd_mods,
            };
            assert!(handle_key(s, &ev, tx));
        });
        rt.frame(0.0);
        assert!(rt.file_dialog().is_some());
        rt.resolve_file_dialog(None).unwrap();
    }

    #[test]
    fn clicking_append_area_adds_new_paragraph_in_preview() {
        let path = temp_markdown("append-test", "# Title\n\nExisting.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "append-block-area");
        rt.key(KeyEvent {
            key: Key::Text("Appended line".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);

        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Appended line")
        );
    }

    #[test]
    fn slash_menu_filters_navigates_and_converts_block_types() {
        let path = temp_markdown("slash-test", "# Top\n\nBody.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "block-add-0");
        rt.key(KeyEvent {
            key: Key::Text("/".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());
        assert!(rt.find("slash-item-h1").is_some());

        rt.key(KeyEvent {
            key: Key::Text("code".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-item-code").is_some());
        assert!(rt.find("slash-item-h1").is_none());

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("slash-menu").is_none());
        let code_id = open_document(&rt.state)
            .blocks
            .first_code_id()
            .expect("converted to code");
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```\n```")
        );

        click(&mut rt, "block-add-0");
        rt.key(KeyEvent {
            key: Key::Text("/h2".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        let ok = open_document(&rt.state)
            .blocks
            .with_block(1, None, |heading| {
                matches!(
                    heading,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Heading(2),
                        edit,
                        ..
                    } if edit.text.is_empty()
                )
            })
            .unwrap_or(false);
        assert!(ok);
    }

    #[test]
    fn input_rules_and_cross_block_enter_backspace_tab_flow_work_like_feishu() {
        let path = temp_markdown("feishu-flow", "# Top\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "block-add-0");
        rt.key(KeyEvent {
            key: Key::Text("[] Watch".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(1, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Task { level: 0, checked: false },
                        edit,
                        ..
                    } if edit.text == "Watch"
                ))
                .unwrap_or(false)
        );
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("- [ ] Watch")
        );

        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(1, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Task { level: 1, .. },
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).blocks.len(), 3);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Task {
                            level: 1,
                            checked: false
                        },
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Paragraph,
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        rt.key(KeyEvent {
            key: Key::Text("`fmt`".into()),
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text(" **bold**".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| b.rich_edit().unwrap().text.clone())
                .unwrap(),
            "fmt bold"
        );
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("`fmt` **bold**")
        );

        click(&mut rt, "block-add-2");
        rt.key(KeyEvent {
            key: Key::Text("```rust".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```rust\n```")
        );
    }

    #[test]
    fn block_add_button_inserts_new_paragraph_below_and_focuses_it() {
        let path = temp_markdown("block-add", "# First\n\nLast.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "block-add-0");
        rt.key(KeyEvent {
            key: Key::Text("Middle".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);

        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# First\n\nMiddle\n\nLast.\n"
        );
    }

    #[test]
    fn block_handle_menu_converts_moves_duplicates_and_deletes_blocks() {
        let path = temp_markdown("block-menu-ops", "# First\n\nSecond.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "block-drag-1");
        assert!(rt.find("block-menu").is_some());
        click(&mut rt, "block-convert-h2");
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# First\n\n## Second.\n"
        );

        click(&mut rt, "block-drag-1");
        click(&mut rt, "block-menu-up");
        assert!(rt.find("block-menu").is_none());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "## Second.\n\n# First\n"
        );

        click(&mut rt, "block-drag-0");
        click(&mut rt, "block-menu-duplicate");
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "## Second.\n\n## Second.\n\n# First\n"
        );

        click(&mut rt, "block-drag-0");
        click(&mut rt, "block-menu-delete");
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "## Second.\n\n# First\n"
        );
    }

    #[test]
    fn dragging_block_handle_reorders_blocks_losslessly() {
        let path = temp_markdown("block-drag-reorder", "# First\n\nSecond.\n\nThird.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let (x, y) = rt.find("block-drag-0").expect("block-drag-0 mounted");
        let b1_y = rt
            .find("preview-block-1")
            .expect("preview-block-1 mounted")
            .1;
        let b2_y = rt
            .find("preview-block-2")
            .expect("preview-block-2 mounted")
            .1;
        let drop_y = b2_y + 12.0;

        rt.pointer_down(x, y);
        rt.pointer_move(x, (y + b1_y) * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(x, drop_y);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("block-drop-indicator").is_some());
        rt.pointer_up(x, drop_y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        assert!(rt.find("block-drop-indicator").is_none());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "Second.\n\nThird.\n\n# First\n"
        );
    }

    #[test]
    fn format_toolbar_mounts_on_selection_with_block_picker_marks_and_link_popover() {
        let mut rt = runtime();
        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{para_id}"));
        assert!(rt.find("format-toolbar").is_none());

        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) else {
                panic!("expected rich block");
            };
            let pos = edit.text.find("Claude Desktop").unwrap();
            edit.set_selection(pos, pos + "Claude Desktop".len());
            edit.focused = true;
            doc.focused_block = Some(para_id);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("format-toolbar").is_some());
        assert!(rt.find("format-block-type").is_some());

        click(&mut rt, "format-bold");
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("**Claude Desktop**")
        );
        assert!(rt.find("format-toolbar").is_some());

        click(&mut rt, "format-bold");
        assert!(
            !open_document(&rt.state)
                .markdown_text()
                .contains("**Claude Desktop**")
        );

        rt.key(KeyEvent {
            key: Key::Command('i'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("*Claude Desktop*")
        );

        rt.key(KeyEvent {
            key: Key::Command('e'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("*`Claude Desktop`*")
        );

        rt.key(KeyEvent {
            key: Key::Command('x'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("*~~`Claude Desktop`~~*")
        );

        click(&mut rt, "format-block-type");
        assert!(rt.find("format-block-menu").is_some());
        click(&mut rt, "format-block-h2");
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("## 一个贴近 *~~`Claude Desktop`~~*")
        );

        click(&mut rt, "format-link");
        assert!(rt.find("link-popover").is_some());
        rt.key(KeyEvent {
            key: Key::Text("https://feishu.cn".into()),
            mods: Mods::default(),
        });
        click(&mut rt, "link-apply");
        assert!(rt.find("link-popover").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("[*~~`Claude Desktop`~~*](https://feishu.cn)")
        );
    }

    #[test]
    fn smart_paste_converts_url_to_rich_link_and_local_images_in_preview_editor() {
        let dir = std::env::temp_dir().join("mdx_smart_paste_test");
        let _ = std::fs::create_dir_all(dir.join("assets"));
        let doc_path = dir.join("note.md");
        let img_path = dir.join("assets").join("shot.png");
        std::fs::write(&doc_path, "Read the guide.\n").unwrap();

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &doc_path));
        rt.frame(0.0);
        let _ = std::fs::remove_file(&doc_path);
        let _ = std::fs::remove_dir_all(&dir);

        let block_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        click(&mut rt, &format!("rich-block-{block_id}"));
        rt.update(|s, _| {
            let doc = s.active_document_mut().unwrap();
            let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(0) else {
                panic!("expected rich block");
            };
            let pos = edit.text.find("guide").unwrap();
            edit.set_selection(pos, pos + "guide".len());
            edit.focused = true;
            doc.focused_block = Some(block_id);
        });
        rt.frame(1.0 / 60.0);

        rt.paste("https://example.com/docs");
        rt.frame(1.0 / 60.0);
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "Read the [guide](https://example.com/docs).\n"
        );

        rt.paste_content(rune::ClipboardContent::new("").with_files([img_path]));
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("![shot](assets/shot.png)")
        );
    }

    #[test]
    fn inline_rich_table_renders_directly_shows_floating_toolbar_on_focus_and_supports_slash_table()
    {
        let mut rt = runtime();
        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("sample has table");
        assert!(rt.find(&format!("rich-table-{table_id}")).is_some());
        assert!(rt.find("table-toolbar").is_none());

        click(&mut rt, &table::cell_key(table_id, 1, 1));
        assert!(rt.find("table-toolbar").is_some());
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("-dev".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("`/var/lib/app-dev`")
        );

        click(&mut rt, "table-add-row");
        assert!(rt.find(&table::cell_key(table_id, 6, 0)).is_some());

        click(&mut rt, "table-add-col");
        assert!(rt.find(&table::cell_key(table_id, 0, 4)).is_some());

        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_some());

        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_none());

        click(&mut rt, "block-add-0");
        for ch in ["/t", "a", "b", "l", "e"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("table-toolbar").is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("| 列 1 | 列 2 |")
        );
    }

    #[test]
    fn code_block_language_picker_changes_language_in_preview_and_editor() {
        let mut rt = runtime();
        let (code_idx, code_id) = {
            let doc = open_document(&rt.state);
            (0..doc.blocks.len())
                .find(|&i| doc.blocks.is_code_at(i))
                .map(|i| (i, doc.blocks.id_at(i).unwrap()))
                .expect("sample has code block")
        };
        rt.update(|_, tx| tx.scroll_key_to(format!("preview-block-{code_idx}"), 140.0));
        rt.frame(1.0 / 60.0);

        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_none());

        for ch in ["g", "o"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        click(&mut rt, "code-lang-opt-go");
        assert!(rt.find("code-lang-picker").is_none());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_none());
        assert!(open_document(&rt.state).markdown_text().contains("```go\n"));
        assert!(open_document(&rt.state).is_dirty());

        click(&mut rt, &format!("code-block-{code_id}"));
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());

        for ch in ["p", "y", "t", "h", "o", "n"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("code-lang-picker").is_none());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```python\n")
        );

        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("code-lang-picker").is_none());
        assert!(rt.find(&format!("code-editor-{code_id}")).is_some());

        click(&mut rt, &format!("code-lang-{code_id}"));
        click(&mut rt, "code-lang-opt-plain");
        assert!(rt.find("code-lang-picker").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```\nfn main()")
        );
    }

    #[test]
    fn code_block_language_picker_supports_custom_language() {
        let path = temp_markdown("code-lang-custom", "```\nDISPLAY 'HI'.\n```\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let code_id = open_document(&rt.state)
            .blocks
            .first_code_id()
            .expect("has code block");
        click(&mut rt, &format!("code-lang-{code_id}"));
        assert!(rt.find("code-lang-picker").is_some());

        for ch in ["c", "o", "b", "o", "l"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        assert!(rt.find("code-lang-opt-custom").is_some());
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("code-lang-picker").is_none());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .starts_with("```cobol\nDISPLAY 'HI'.\n")
        );
    }

    #[test]
    fn tab_context_menu_closes_other_left_and_right_tabs_with_active_index_invariants() {
        let path_a = temp_markdown("ctx-a", "# Alpha\n");
        let path_b = temp_markdown("ctx-b", "# Beta\n");
        let path_c = temp_markdown("ctx-c", "# Gamma\n");
        let mut rt = runtime();

        rt.update(|s, _| load_file(s, &path_a));
        rt.update(|s, _| load_file(s, &path_b));
        rt.update(|s, _| load_file(s, &path_c));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        std::fs::remove_file(&path_a).unwrap();
        std::fs::remove_file(&path_b).unwrap();
        std::fs::remove_file(&path_c).unwrap();
        assert_eq!(rt.state.tabs.len(), 4);
        assert_eq!(rt.state.active, 3);

        // Middle tab (index 1) has both left and right enabled.
        let tab1_key = format!("t-{}", rt.state.tabs[1].key_id());
        let (x, y) = rt.find(&tab1_key).expect("tab1 mounted");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("tab-context-menu").is_some());
        assert!(rt.find("tab-ctx-close").is_some());
        assert!(rt.find("tab-ctx-close-others").is_some());
        assert!(rt.find("tab-ctx-close-left").is_some());
        assert!(rt.find("tab-ctx-close-right").is_some());

        // Close tabs to the left of index 1 -> removes index 0, active shifts from 3 to 2.
        click(&mut rt, "tab-ctx-close-left");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("tab-context-menu").is_none());
        assert_eq!(rt.state.tabs.len(), 3);
        assert_eq!(rt.state.active, 2);
        assert_eq!(open_document(&rt.state).path(), Some(path_c.as_path()));

        // Close tabs to the right of index 1 -> removes index 2, active clamps to 1.
        let tab1_key = format!("t-{}", rt.state.tabs[1].key_id());
        let (x, y) = rt.find(&tab1_key).expect("tab1 mounted");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        click(&mut rt, "tab-ctx-close-right");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 2);
        assert_eq!(rt.state.active, 1);
        assert_eq!(open_document(&rt.state).path(), Some(path_b.as_path()));

        // Right-click tab 0 (first tab): left is disabled, clicking disabled item is a no-op.
        let tab0_key = format!("t-{}", rt.state.tabs[0].key_id());
        let (x0, y0) = rt.find(&tab0_key).expect("tab0 mounted");
        rt.secondary_down(x0, y0);
        rt.secondary_up(x0, y0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        click(&mut rt, "tab-ctx-close-left");
        assert_eq!(rt.state.tabs.len(), 2);

        // Close other tabs from tab 0 -> only tab 0 remains and becomes active.
        let (x0, y0) = rt.find(&tab0_key).expect("tab0 mounted");
        rt.secondary_down(x0, y0);
        rt.secondary_up(x0, y0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        click(&mut rt, "tab-ctx-close-others");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tabs.len(), 1);
        assert_eq!(rt.state.active, 0);
        assert_eq!(open_document(&rt.state).path(), Some(path_a.as_path()));

        // Escape closes context menu.
        let (x0, y0) = rt.find(&tab0_key).expect("tab0 mounted");
        rt.secondary_down(x0, y0);
        rt.secondary_up(x0, y0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("tab-context-menu").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("tab-context-menu").is_none());
    }

    #[test]
    fn switching_language_updates_settings_chrome_empty_state_and_menus() {
        let mut rt = runtime();
        click(&mut rt, "settings-button");
        assert!(rt.find("lang-zh").is_some());
        assert!(rt.find("lang-en").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("语言")),
            "default language is Chinese"
        );

        click(&mut rt, "lang-en");
        assert_eq!(rt.state.appearance.language, Language::En);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Language")),
            "settings switches to English"
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Appearance")),
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Default")),
        );

        click(&mut rt, "settings-close");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Copy")),
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|t| t.starts_with("Expand "))),
        );

        // Right-click tab in English mode
        let tab_key = active_tab_key(&rt.state);
        let (tx, ty) = rt.find(&tab_key).expect("tab mounted");
        rt.secondary_down(tx, ty);
        rt.secondary_up(tx, ty);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Close Other Tabs")),
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        // Empty state in English mode
        close_active_tab_button(&mut rt);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Open File")),
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("New Document")),
        );
        assert!(rt.find("open-sample").is_none());

        // Switch back to Chinese
        click(&mut rt, "settings-button");
        click(&mut rt, "lang-zh");
        assert_eq!(rt.state.appearance.language, Language::Zh);
        click(&mut rt, "settings-close");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("打开文件")),
        );
    }

    #[test]
    fn collapsed_code_block_renders_preview_slice_while_preserving_full_copy_and_expand() {
        let mut md = String::from("# Code Slice Test\n\n```rust\n");
        for i in 0..60 {
            md.push_str(&format!("let line_{i:02} = {i};\n"));
        }
        md.push_str("```\n");
        let path = temp_markdown("code-slice", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("展开 60 行")),
            "expand button displays true line count"
        );
        let joined_collapsed: String = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined_collapsed.contains("line_00"));
        assert!(
            !joined_collapsed.contains("line_59"),
            "collapsed preview only parses leading lines"
        );

        click(&mut rt, "copy-code-0");
        assert!(
            rt.copy_request
                .as_ref()
                .is_some_and(|w| w.content().text().contains("line_59")),
            "copying collapsed code block copies full unclipped source"
        );

        click(&mut rt, "expand-code-0");
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let joined_expanded: String = rt
            .elements()
            .iter()
            .filter_map(|e| e.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined_expanded.contains("line_59"),
            "expanding code block mounts full source"
        );
    }

    #[test]
    fn virtualized_large_document_mounts_bounded_elements_and_supports_outline_jump_and_table_edit()
    {
        let mut md = String::from("# Top Heading\n\n");
        for i in 0..75 {
            md.push_str(&format!(
                "Paragraph number {i} with some prose content for height.\n\n"
            ));
        }
        md.push_str(concat!(
            "## Bottom Section\n\n",
            "| Col A | Col B |\n",
            "|:--|:--|\n",
            "| val1 | val2 |\n",
        ));
        let path = temp_markdown("virtual-doc", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let total_blocks = open_document(&rt.state).blocks.len();
        assert!(total_blocks > 75);
        let mounted_blocks = rt
            .elements()
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("preview-block-"))
            })
            .count();
        assert!(
            mounted_blocks < total_blocks,
            "virtual_rows mounted {mounted_blocks} of {total_blocks} blocks"
        );

        let bottom_key = open_document(&rt.state)
            .cached_headings
            .iter()
            .find(|h| h.text == "Bottom Section")
            .expect("bottom heading cached")
            .key
            .clone();
        assert!(
            rt.find(&bottom_key).is_none(),
            "offscreen bottom heading should not be mounted initially"
        );

        click(&mut rt, "outline-toggle");
        click(&mut rt, &format!("outline-row-{bottom_key}"));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find(&bottom_key).is_some(),
            "outline jump scrolls to and mounts offscreen virtual heading"
        );

        let table_id = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("trailing table present");
        let cell = table::cell_key(table_id, 1, 0);
        assert!(rt.find(&cell).is_some());
        click(&mut rt, &cell);
        assert!(rt.find("table-toolbar").is_some());
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("X".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).is_dirty());
        assert!(open_document(&rt.state).markdown_text().contains("val1X"));
    }

    #[test]
    fn toggling_outline_preserves_prose_width_and_avoids_reflow() {
        let mut rt = runtime();
        let w_closed = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("preview-block-0"))
            .expect("preview-block-0 mounted")
            .rect[2];
        assert!(
            (w_closed - 760.0).abs() < 0.5,
            "expected 760px prose width, got {w_closed}"
        );

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert!(rt.find("outline-divider").is_some());
        let w_open = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("preview-block-0"))
            .expect("preview-block-0 mounted with outline open")
            .rect[2];
        assert!(
            (w_open - w_closed).abs() < 0.5,
            "opening outline must keep prose width steady: closed={w_closed}, open={w_open}"
        );

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_none());
        let w_after_close = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("preview-block-0"))
            .expect("preview-block-0 mounted after outline close")
            .rect[2];
        assert!(
            (w_after_close - w_closed).abs() < 0.5,
            "closing outline must keep prose width steady: closed={w_closed}, after={w_after_close}"
        );
    }

    #[test]
    fn wide_table_columns_align_without_overlap_and_mount_horizontal_scrollbar() {
        let md = concat!(
            "## 附录 B: 源码索引\n\n",
            "| 文件 | 关键函数 | 说明 |\n",
            "|:--|:--|:--|\n",
            "| `crates/runtime/src/storage/page_cache.rs` | `mmap()` | MAP_SHARED -> MAP_PRIVATE 映射检查与权限校验 |\n",
            "| `crates/runtime/src/storage/page_cache.rs:369` | `msync()` | MS_INVALIDATE -> 触发页面缓存失效与磁盘回写 |\n",
            "| `crates/runtime/src/memory/region_map.rs:190` | `fill_mapped_page()` | 缺页时从文件 pread 读取数据填充物理页面 |\n",
            "| `crates/runtime/src/memory/region_map.rs:117` | `sync_mapped_region()` | iInval=1 时调用 InvalidateRegionHook 清理映射 |\n",
            "| `crates/runtime/src/memory/allocator.rs:97` | `invalidate_region_hook()` | 释放物理页，下次访问重新触发缺页异常加载 |\n",
            "| `crates/runtime/src/io/block_device.rs:191` | `device_pwrite()` | 纯文件驱动写，不经 VMM 映射区域缓存同步 |\n",
            "| `crates/runtime/src/memory/fault_handler.rs:774` | `handle_shared_fault()` | SHARED 缺页处理与写时回填逻辑 |\n",
        );
        let path = temp_markdown("wide-table", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("wide table block exists");

        let elements = rt.elements();
        let rect_of = |key: &str| -> [f32; 4] {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing element {key}"))
                .rect
        };

        for r in 1..=7 {
            for c in 0..3 {
                let h = rect_of(&format!("table-{tid}-wrap-0-{c}"));
                let b = rect_of(&format!("table-{tid}-wrap-{r}-{c}"));
                assert!(
                    (h[0] - b[0]).abs() < 0.5 && (h[2] - b[2]).abs() < 0.5,
                    "row {r} col {c} should match header column bounds: header={h:?}, body={b:?}"
                );
            }
            let c0 = rect_of(&format!("table-{tid}-wrap-{r}-0"));
            let c1 = rect_of(&format!("table-{tid}-wrap-{r}-1"));
            let c2 = rect_of(&format!("table-{tid}-wrap-{r}-2"));
            assert!(
                c0[0] + c0[2] <= c1[0] + 0.5,
                "row {r} col 0 overlaps col 1: c0={c0:?}, c1={c1:?}"
            );
            assert!(
                c1[0] + c1[2] <= c2[0] + 0.5,
                "row {r} col 1 overlaps col 2: c1={c1:?}, c2={c2:?}"
            );

            for c in 0..3 {
                let wrap = rect_of(&format!("table-{tid}-wrap-{r}-{c}"));
                let cell = rect_of(&format!("table-{tid}-cell-{r}-{c}"));
                assert!(
                    cell[0] + cell[2] <= wrap[0] + wrap[2] + 0.5,
                    "row {r} col {c} text overflows wrapper: cell={cell:?}, wrap={wrap:?}"
                );
            }
        }

        let grid = rect_of(&format!("table-grid-{tid}"));
        let scroll = rect_of(&format!("table-scroll-{tid}"));
        assert!(
            grid[2] > scroll[2] + 0.5,
            "wide table grid ({}) should overflow horizontal viewport ({})",
            grid[2],
            scroll[2]
        );
        assert!(
            rt.find("scroll-bar").is_some(),
            "wide table must mount a horizontal scroll bar"
        );

        let before_c2 = rect_of(&format!("table-{tid}-wrap-1-2"))[0];
        let scroll_key = format!("table-scroll-{tid}");
        rt.update(move |_, tx| tx.scroll_to_x(scroll_key, 200.0));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let after_c2 = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{tid}-wrap-1-2")))
            .expect("cell wrap after scroll")
            .rect[0];
        assert!(
            after_c2 < before_c2 - 50.0,
            "horizontal scroll should shift col 2 left: before={before_c2}, after={after_c2}"
        );
    }

    #[test]
    fn narrow_table_fills_width_without_horizontal_overflow() {
        let md = "| A | B |\n|:--|:--|\n| 1 | 2 |\n";
        let path = temp_markdown("narrow-table", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("narrow table block exists");

        let elements = rt.elements();
        let grid = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-grid-{tid}")))
            .expect("table-grid")
            .rect;
        let scroll = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-scroll-{tid}")))
            .expect("table-scroll")
            .rect;
        assert!(
            grid[2] <= scroll[2] + 0.5,
            "narrow table grid ({}) should not overflow scroll viewport ({})",
            grid[2],
            scroll[2]
        );
    }

    #[test]
    fn long_unbroken_token_in_paragraph_and_table_wraps_inside_bounds() {
        let token = "x".repeat(120);
        let md = format!(
            "https://example.invalid/{token}\n\n| Key | Value |\n|:--|:--|\n| `{token}` | ok |\n"
        );
        let path = temp_markdown("long-tokens", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let (para_id, table_id) = {
            let doc = open_document(&rt.state);
            let pid = doc.blocks.id_at(0).unwrap();
            let tid = doc.blocks.id_at(1).unwrap();
            (pid, tid)
        };
        let elements = rt.elements();
        let para_rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("rich-block-{para_id}")))
            .expect("paragraph block")
            .rect;
        assert!(
            para_rect[2] <= 760.5,
            "unbroken URL paragraph width {} must stay inside 760pt prose column",
            para_rect[2]
        );

        let wrap0 = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{table_id}-wrap-1-0")))
            .expect("wrap-1-0")
            .rect;
        let wrap1 = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{table_id}-wrap-1-1")))
            .expect("wrap-1-1")
            .rect;
        let cell0 = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{table_id}-cell-1-0")))
            .expect("cell-1-0")
            .rect;
        assert!(
            cell0[0] + cell0[2] <= wrap0[0] + wrap0[2] + 0.5
                && wrap0[0] + wrap0[2] <= wrap1[0] + 0.5,
            "long unbroken token in col 0 must wrap within col 0: cell0={cell0:?}, wrap0={wrap0:?}, wrap1={wrap1:?}"
        );
    }

    #[test]
    fn wide_preview_code_block_wraps_without_horizontal_scrollbar_and_clicks_to_edit() {
        let long_line = format!("let x = \"{}\";", "a".repeat(160));
        let md = format!("```rust\n{long_line}\n```\n");
        let path = temp_markdown("wide-code", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let code_id = open_document(&rt.state)
            .blocks
            .first_code_id()
            .expect("code block exists");
        let card_key = format!("code-block-{code_id}");
        let card_rect = element_rect(&mut rt, &card_key);
        assert!(
            rt.find("scroll-x").is_none(),
            "wrapped preview code block must not mount horizontal scroll viewport"
        );
        let code_rect = element_rect(&mut rt, "code");
        assert!(
            code_rect[2] <= card_rect[2] + 0.5,
            "preview code rect {code_rect:?} must fit inside card rect {card_rect:?}"
        );

        click(&mut rt, &card_key);
        assert!(
            rt.find(&format!("code-editor-{code_id}")).is_some(),
            "clicking wide code block still opens code editor"
        );
    }

    #[test]
    fn unfocused_rich_blocks_avoid_textbox_overhead_until_clicked() {
        let mut rt = runtime();
        let initial_textboxes = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "textbox")
            .count();
        assert_eq!(
            initial_textboxes, 0,
            "unfocused rich/table blocks must not mount live text_input widgets"
        );

        let para_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{para_id}"));
        let focused_textboxes = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "textbox")
            .count();
        assert_eq!(
            focused_textboxes, 1,
            "clicking a rich block promotes only that block to a live textbox"
        );
        rt.key(KeyEvent {
            key: Key::Text("!".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(open_document(&rt.state).markdown_text().contains('!'));
    }

    #[test]
    fn cached_row_heights_reflect_block_types() {
        let mut big_code = String::from("```rust\n");
        for i in 0..30 {
            big_code.push_str(&format!("let x_{i} = {i};\n"));
        }
        big_code.push_str("```\n\n");
        let md = format!(
            concat!(
                "# Heading\n\n",
                "Short paragraph.\n\n",
                "{code}",
                "| Col A | Col B |\n",
                "|:--|:--|\n",
                "| row 1 a | row 1 b |\n",
                "| row 2 a | row 2 b |\n",
                "| row 3 a | row 3 b |\n",
            ),
            code = big_code
        );
        let doc = OpenDocument::file(md, PathBuf::from("heights.md"));
        assert_eq!(doc.cached_row_heights.len(), doc.blocks.len());
        assert!(doc.cached_row_heights[0] > 20.0);
        assert!(doc.cached_row_heights[1] > 20.0);
        assert!(
            doc.cached_row_heights[2] > 180.0,
            "collapsed code block estimate should exceed 180 pt, got {}",
            doc.cached_row_heights[2]
        );
        assert!(
            doc.cached_row_heights[3] > 120.0,
            "4-row table estimate should exceed 120 pt, got {}",
            doc.cached_row_heights[3]
        );
    }

    #[test]
    fn brand_icons_and_app_icon_pngs_are_valid() {
        const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        assert!(APP_ICON_LIGHT_PNG.starts_with(PNG_MAGIC));
        assert!(APP_ICON_DARK_PNG.starts_with(PNG_MAGIC));
        assert_eq!(MARKDOWN_MARK.view_box(), Some([0.0, 0.0, 64.0, 64.0]));
    }

    #[test]
    fn outline_sidebar_drawer_animates_smoothly_on_open_and_close() {
        let mut rt = runtime();
        let (tx, ty) = rt.find("outline-toggle").expect("outline-toggle mounted");

        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }

        let target_w = OUTLINE_PANEL_WIDTH + OUTLINE_DIVIDER_WIDTH;
        let (slot_mid, _) = rt
            .presented("outline-slot")
            .expect("outline-slot presented mid-open");
        let (pane_mid, _) = rt
            .presented("content-pane")
            .expect("content-pane presented mid-open");
        assert!(
            slot_mid[2] > 1.0 && slot_mid[2] < target_w - 1.0,
            "expected outline-slot mid-open width between 1 and {target_w}, got {}",
            slot_mid[2]
        );
        assert!(
            (pane_mid[0] - slot_mid[2]).abs() < 1.0,
            "content-pane x {} must track outline-slot width {} without gaps",
            pane_mid[0],
            slot_mid[2]
        );

        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        let (slot_open, _) = rt
            .presented("outline-slot")
            .expect("outline-slot settled open");
        let (panel_open, _) = rt
            .presented("outline-panel")
            .expect("outline-panel settled open");
        assert!(
            (slot_open[2] - target_w).abs() < 0.5,
            "expected settled outline-slot width {target_w}, got {}",
            slot_open[2]
        );
        assert!(
            (panel_open[2] - OUTLINE_PANEL_WIDTH).abs() < 0.5,
            "expected settled outline-panel width {OUTLINE_PANEL_WIDTH}, got {}",
            panel_open[2]
        );

        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find("outline-panel").is_none(),
            "outline-panel should exit immediately after close toggle"
        );

        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        let (slot_close_mid, _) = rt
            .presented("outline-slot")
            .expect("outline-slot presented mid-close");
        assert!(
            slot_close_mid[2] > 1.0 && slot_close_mid[2] < target_w - 1.0,
            "expected outline-slot mid-close width between 1 and {target_w}, got {}",
            slot_close_mid[2]
        );

        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        let (slot_closed, _) = rt
            .presented("outline-slot")
            .expect("outline-slot settled closed");
        assert!(
            slot_closed[2] < 0.5,
            "expected settled outline-slot width 0, got {}",
            slot_closed[2]
        );
    }

    #[test]
    fn outline_divider_hover_highlights_blue_and_drag_resizes_sidebar() {
        let mut rt = runtime();
        click(&mut rt, "outline-toggle");
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }

        let (hx, hy) = rt
            .find("outline-resize-handle")
            .expect("outline-resize-handle mounted");
        rt.pointer_move(hx, hy);
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.cursor(), Cursor::ResizeColumn);
        let (_, hovered_opacity) = rt
            .presented("outline-resize-indicator")
            .expect("outline-resize-indicator presented on hover");
        assert!(
            hovered_opacity > 0.9,
            "expected hovered indicator opacity > 0.9, got {hovered_opacity}"
        );

        rt.pointer_move(hx + 120.0, hy);
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        let (_, idle_opacity) = rt
            .presented("outline-resize-indicator")
            .expect("outline-resize-indicator presented after unhover");
        assert!(
            idle_opacity < 0.1,
            "expected unhovered indicator opacity < 0.1, got {idle_opacity}"
        );

        let (hx, hy) = rt
            .find("outline-resize-handle")
            .expect("outline-resize-handle mounted");
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx + 80.0, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx + 80.0, hy);
        rt.frame(1.0 / 60.0);

        let (panel_rect, _) = rt
            .presented("outline-panel")
            .expect("outline-panel resized");
        let (pane_rect, _) = rt.presented("content-pane").expect("content-pane shifted");
        assert!(
            (panel_rect[2] - 316.0).abs() < 0.5,
            "expected resized outline width 316.0, got {}",
            panel_rect[2]
        );
        assert!(
            (pane_rect[0] - 317.0).abs() < 0.5,
            "expected content-pane x 317.0, got {}",
            pane_rect[0]
        );

        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx - 300.0, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx - 300.0, hy);
        rt.frame(1.0 / 60.0);
        let (min_panel, _) = rt.presented("outline-panel").unwrap();
        assert!(
            (min_panel[2] - OUTLINE_MIN_WIDTH).abs() < 0.5,
            "expected clamped min outline width {OUTLINE_MIN_WIDTH}, got {}",
            min_panel[2]
        );

        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx + 500.0, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx + 500.0, hy);
        rt.frame(1.0 / 60.0);
        let (max_panel, _) = rt.presented("outline-panel").unwrap();
        let (max_pane, _) = rt.presented("content-pane").unwrap();
        assert!(
            (max_panel[2] - OUTLINE_MAX_WIDTH).abs() < 0.5,
            "expected clamped max outline width {OUTLINE_MAX_WIDTH}, got {}",
            max_panel[2]
        );
        assert!(
            max_pane[2] >= OUTLINE_MIN_CONTENT_WIDTH - 0.5,
            "expected content-pane width >= {OUTLINE_MIN_CONTENT_WIDTH}, got {}",
            max_pane[2]
        );

        let before_escape_w = max_panel[2];
        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(hx - 100.0, hy);
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.pointer_up(hx - 100.0, hy);
        rt.frame(1.0 / 60.0);
        let (after_escape, _) = rt.presented("outline-panel").unwrap();
        assert!(
            (after_escape[2] - before_escape_w).abs() < 0.5,
            "expected Escape to cancel drag and restore {before_escape_w}, got {}",
            after_escape[2]
        );

        let (hx, hy) = rt.find("outline-resize-handle").unwrap();
        rt.pointer_move(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        for _ in 0..45 {
            rt.frame(1.0 / 60.0);
        }
        let (reset_panel, _) = rt.presented("outline-panel").unwrap();
        assert!(
            (reset_panel[2] - OUTLINE_PANEL_WIDTH).abs() < 0.5,
            "expected double-click to reset outline width to {OUTLINE_PANEL_WIDTH}, got {}",
            reset_panel[2]
        );
    }

    #[test]
    fn outline_minimap_expands_on_hover_jumps_to_heading_and_hides_when_sidebar_opens() {
        let mut md = String::from("# Top Heading\n\nIntro paragraph.\n\n## Section One\n\n");
        for i in 0..15 {
            md.push_str(&format!(
                "Paragraph one-{i} with enough text for scrolling.\n\n"
            ));
        }
        md.push_str("## Target Section\n\n");
        for i in 0..20 {
            md.push_str(&format!("Trailing paragraph two-{i} below target.\n\n"));
        }
        md.push_str("### Subsection Detail\n\nFinal detail paragraph.\n");

        let path = temp_markdown("outline-minimap", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }

        let headings = open_document(&rt.state).cached_headings.clone();
        assert_eq!(headings.len(), 4);

        assert!(rt.find("outline-minimap").is_some());
        assert!(rt.find("outline-minimap-card").is_none());
        for h in &headings {
            assert!(
                rt.find(&format!("minimap-dash-{}", h.key)).is_some(),
                "missing minimap dash for {}",
                h.text
            );
        }
        assert_eq!(
            open_document(&rt.state).active_heading_key(),
            Some(headings[0].key.as_str())
        );

        let (mx, my) = rt.find("outline-minimap").expect("outline-minimap center");
        rt.pointer_move(mx, my);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find("outline-minimap-card").is_some(),
            "hovering outline-minimap should expand floating card"
        );
        for h in &headings {
            assert!(
                rt.find(&format!("minimap-row-{}", h.key)).is_some(),
                "missing minimap row for {}",
                h.text
            );
        }

        let target_key = headings[2].key.clone();
        click(&mut rt, &format!("minimap-row-{target_key}"));
        assert_eq!(
            open_document(&rt.state).active_heading_key(),
            Some(target_key.as_str())
        );

        rt.pointer_move(900.0, 400.0);
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find("outline-minimap-card").is_none(),
            "moving pointer away should collapse minimap card"
        );
        assert!(rt.find("outline-minimap").is_some());

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-panel").is_some());
        assert!(
            rt.find("outline-minimap-anchor").is_none(),
            "minimap should hide while sidebar drawer is open"
        );

        click(&mut rt, "outline-toggle");
        assert!(rt.find("outline-minimap-anchor").is_some());
        assert!(rt.find("outline-minimap").is_some());
    }

    #[test]
    fn dual_mode_single_source_of_truth_and_fingerprint_dirty_tracking() {
        let initial = "# Heading\n\nInitial paragraph.\n";
        let path = temp_markdown("single-source", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.mode, DocumentMode::Preview);
            assert!(doc.edit.text.is_empty());
            assert!(!doc.blocks.is_empty());
            assert!(!doc.is_dirty());
        }

        click(&mut rt, "mode-toggle");
        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.mode, DocumentMode::Source);
            assert_eq!(doc.edit.text, initial);
            assert!(doc.blocks.is_empty());
            assert!(!doc.is_dirty());
        }

        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.edit.text.push_str("\nExtra line\n");
            doc.update_dirty_flag();
        });
        assert!(open_document(&rt.state).is_dirty());

        click(&mut rt, "mode-toggle");
        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.mode, DocumentMode::Preview);
            assert!(doc.edit.text.is_empty());
            assert!(doc.is_dirty());
            assert!(doc.markdown_text().contains("Extra line"));
        }

        let last_idx = open_document(&rt.state).blocks.len() - 1;
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.delete_editor_block(last_idx);
        });
        assert!(!open_document(&rt.state).is_dirty());

        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                edit.text.push_str(" Saved.");
            }
            doc.mark_blocks_modified();
        });
        assert!(open_document(&rt.state).is_dirty());

        rt.update(|s, _| write_document_to_path(s, path.clone()));
        assert!(!open_document(&rt.state).is_dirty());
        let saved_disk = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(saved_disk.contains("Initial paragraph. Saved."));
    }

    #[test]
    fn large_document_initial_mount_keeps_materialized_blocks_bounded() {
        let mut md = String::from("# Big Doc\n\n");
        for i in 0..420 {
            md.push_str(&format!("Paragraph item {i} in a very long document.\n\n"));
        }
        let path = temp_markdown("lazy-large-doc", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert!(doc.blocks.len() > 400);
        assert!(
            doc.blocks.materialized_count() < 80,
            "initial viewport should materialize far fewer than 80 blocks, got {}",
            doc.blocks.materialized_count()
        );
    }

    #[test]
    fn mermaid_diagrams_render_edit_live_preview_handle_errors_and_switch_via_slash_and_picker() {
        let md = concat!(
            "# Diagrams\n\n",
            "```mermaid\n",
            "flowchart LR\n",
            "    A[Client] --> B[Server]\n",
            "```\n\n",
            "```mermaid\n",
            "kanban\n",
            "    col[Invalid]\n",
            "```\n",
        );
        let path = temp_markdown("mermaid-suite", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }

        let (valid_id, invalid_id) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(1).expect("valid mermaid block"),
                doc.blocks.id_at(2).expect("invalid mermaid block"),
            )
        };
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());
        assert!(rt.find(&format!("mermaid-error-{invalid_id}")).is_some());
        assert!(rt.find("edit-code-0").is_some());
        assert!(rt.find("expand-code-0").is_none());

        rt.update(|s, _| s.appearance.theme = Theme::Dark);
        rt.frame(1.0 / 60.0);
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());
        rt.update(|s, _| s.appearance.theme = Theme::Light);
        rt.frame(1.0 / 60.0);

        click(&mut rt, "edit-code-0");
        assert!(rt.find(&format!("code-editor-{valid_id}")).is_some());
        assert!(
            rt.find(&format!("mermaid-live-preview-{valid_id}"))
                .is_some()
        );
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());

        rt.key(KeyEvent {
            key: Key::Text("\n    B --> C[DB]".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("B --> C[DB]")
        );

        click(&mut rt, "finish-code-edit");
        assert!(rt.find(&format!("code-editor-{valid_id}")).is_none());
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());

        click(&mut rt, &format!("code-lang-{valid_id}"));
        for ch in ["r", "u", "s", "t"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        click(&mut rt, "code-lang-opt-rust");
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_none());

        click(&mut rt, &format!("code-lang-{valid_id}"));
        for ch in ["m", "m", "d"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        click(&mut rt, "code-lang-opt-mermaid");
        assert!(rt.find(&format!("mermaid-diagram-{valid_id}")).is_some());

        click(&mut rt, "block-add-0");
        for ch in ["/", "m", "e", "r", "m", "a", "i", "d"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        assert!(rt.find("slash-item-mermaid").is_some());
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let inserted_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        assert!(rt.find(&format!("code-editor-{inserted_id}")).is_some());
        assert!(
            rt.find(&format!("mermaid-live-preview-{inserted_id}"))
                .is_some()
        );
        assert!(rt.find(&format!("mermaid-diagram-{inserted_id}")).is_some());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("```mermaid\nflowchart LR")
        );
    }

    #[test]
    fn updater_indicator_and_dialogs_transition_across_all_phases() {
        let mut rt = runtime();
        assert!(rt.find("update-indicator").is_none());

        let release = scene_release_info();
        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_available(release.clone());
        });
        rt.frame(1.0 / 60.0);

        assert!(rt.find("update-indicator").is_some());
        assert!(rt.find("update-glyph-available").is_some());

        click(&mut rt, "update-indicator");
        assert!(rt.find("update-dialog").is_some());
        assert!(rt.find("update-confirm-start").is_some());

        click(&mut rt, "update-confirm-start");
        assert!(rt.find("update-dialog").is_none());
        assert!(matches!(
            rt.state.updater.phase,
            updater::UpdatePhase::Downloading { .. }
        ));
        assert!(rt.find("update-glyph-progress").is_some());

        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_downloading_for_test(release.clone(), 0.44);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("update-glyph-progress").is_some());

        click(&mut rt, "update-indicator");
        assert!(rt.find("update-dialog").is_some());
        assert!(rt.find("update-dialog-progress-bar").is_some());
        click(&mut rt, "update-download-hide");
        assert!(rt.find("update-dialog").is_none());

        rt.update(|s, tx| {
            tx.animated();
            s.updater.set_ready_for_test(release.clone());
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("update-glyph-ready").is_some());
        assert!(rt.find("update-indicator").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.key.as_deref() == Some("update-indicator"))
        );

        // Edit active doc so content fingerprint diverges and restart prompt shows unsaved warning.
        rt.update(|s, _| {
            if let Some(doc) = s.active_document_mut() {
                if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_mut(1) {
                    edit.insert(" dirty");
                }
                doc.mark_blocks_modified();
            }
        });
        rt.frame(0.0);

        click(&mut rt, "update-indicator");
        assert!(rt.find("update-dialog").is_some());
        assert!(rt.find("update-confirm-restart").is_some());
        assert!(rt.find("update-unsaved-warning").is_some());

        click(&mut rt, "update-restart-later");
        assert!(rt.find("update-dialog").is_none());
        assert!(rt.find("update-glyph-ready").is_some());
    }

    #[test]
    fn typing_hash_then_numbered_list_creates_heading_list_and_continues_on_enter() {
        let path = temp_markdown("heading-list-flow", "# Doc\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        click(&mut rt, "block-add-0");
        for ch in ["#", "#", " ", "1", ".", " ", "First"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
        }
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# Doc\n\n1. ## First\n"
        );

        // Tab indents while preserving heading level and refreshing numbering.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(1, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Numbered {
                            level: 1,
                            heading: Some(2)
                        },
                        ..
                    }
                ))
                .unwrap_or(false)
        );

        // Shift+Tab back to level 0, then Enter continues with another H2 numbered item.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("Second".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# Doc\n\n1. ## First\n2. ## Second\n"
        );

        // Backspace at offset 0 strips list container first (leaving Heading(2)), then reverts to Paragraph.
        rt.key(KeyEvent {
            key: Key::Home,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Heading(2),
                        ..
                    }
                ))
                .unwrap_or(false)
        );
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .blocks
                .with_block(2, None, |b| matches!(
                    b,
                    EditorBlock::Rich {
                        kind: RichBlockKind::Paragraph,
                        ..
                    }
                ))
                .unwrap_or(false)
        );
    }

    #[test]
    fn block_menu_uses_compact_widths_and_escape_works_on_empty_slash_and_dirty_reopen_keeps_edits()
    {
        let path = temp_markdown(
            "compact-menu-and-guard",
            "# Top\n\nBody.\n\n```rust\nlet x = 1;\n```\n",
        );
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        // Rich block menu: 156px compact width with 2x4 conversion grid.
        click(&mut rt, "block-drag-1");
        let rich_menu = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("block-menu"))
            .expect("rich block-menu mounted");
        assert!(
            (rich_menu.rect[2] - 156.0).abs() < 1.0,
            "expected ~156px rich block menu, got {}",
            rich_menu.rect[2]
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("block-menu").is_none());

        // Code block menu: 140px compact width without conversion grid.
        click(&mut rt, "block-drag-2");
        let code_menu = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("block-menu"))
            .expect("code block-menu mounted");
        assert!(
            (code_menu.rect[2] - 140.0).abs() < 1.0,
            "expected ~140px code block menu, got {}",
            code_menu.rect[2]
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);

        // Slash query with zero matching commands still dismisses cleanly on Escape without blurring.
        click(&mut rt, "block-add-0");
        rt.key(KeyEvent {
            key: Key::Text("/dev/container".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(rt.find("slash-menu").is_none());
        assert!(open_document(&rt.state).focused_block.is_some());

        // Re-opening an already open dirty file switches to it instead of overwriting unsaved edits.
        let edited_md = open_document(&rt.state).markdown_text();
        assert!(edited_md.contains("/dev/container"));
        rt.update(|s, _| s.new_empty_tab());
        rt.frame(0.0);
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("/dev/container")
        );
        std::fs::remove_file(&path).unwrap();

        // Global shortcuts accept Key::Command (the variant Rune emits on native desktops).
        let cmd_mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        rt.update(|s, tx| {
            assert!(handle_key(
                s,
                &KeyEvent {
                    key: Key::Command('/'),
                    mods: cmd_mods
                },
                tx
            ));
        });
        rt.frame(0.0);
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);

        rt.update(|s, tx| {
            assert!(handle_key(
                s,
                &KeyEvent {
                    key: Key::Command(','),
                    mods: cmd_mods
                },
                tx
            ));
        });
        rt.frame(0.0);
        assert!(rt.find("settings-panel").is_some());
    }

    #[test]
    fn cancelled_block_drag_does_not_reorder_blocks() {
        let path = temp_markdown("cancel-drag", "# First\n\nSecond.\n\nThird.\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);
        std::fs::remove_file(&path).unwrap();

        let (x, y) = rt.find("block-drag-0").expect("block-drag-0 mounted");
        let b2_y = rt.find("preview-block-2").expect("preview-block-2").1;
        rt.pointer_down(x, y);
        rt.pointer_move(x, b2_y + 12.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("block-drop-indicator").is_some());

        // Pressing Escape mid-drag cancels the pointer gesture; blocks must remain unchanged.
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("block-drop-indicator").is_none());
        assert_eq!(
            open_document(&rt.state).markdown_text(),
            "# First\n\nSecond.\n\nThird.\n"
        );
    }

    #[test]
    fn typing_in_table_cell_keeps_other_columns_locked_without_squeezing_left() {
        let md = concat!(
            "## 环境\n\n",
            "| 项 | 值 |\n",
            "|:--|:--|\n",
            "| 平台 | Linux / ARM64 |\n",
            "| CPU | Cortex-A55, ARMv8-A, 4 核, 最高 2.0GHz, 当前 1.8GHz |\n",
        );
        let path = temp_markdown("table-col-lock", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let tid = open_document(&rt.state)
            .blocks
            .first_table_id()
            .expect("table exists");
        let left_key = format!("table-{tid}-wrap-2-0");
        let left_before = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(left_key.as_str()))
            .expect("left wrap mounted")
            .rect;

        click(&mut rt, &table::cell_key(tid, 2, 1));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Text("dddddddddddd".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let left_after = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(left_key.as_str()))
            .expect("left wrap still mounted")
            .rect;
        assert!(
            (left_after[2] - left_before[2]).abs() < 0.01,
            "left column width squeezed from {} to {}",
            left_before[2],
            left_after[2]
        );
    }

    #[test]
    fn activating_h3_minimap_row_does_not_shift_its_text_left() {
        let md = "# Root\n\n## Section\n\n### Subsection A\n\n### Subsection B\n";
        let path = temp_markdown("minimap-h3-align", md);
        let mut rt = runtime();
        rt.update(|s, _| {
            load_file(s, &path);
            s.outline_minimap_open = true;
        });
        std::fs::remove_file(&path).unwrap();
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        let h2_key = open_document(&rt.state).cached_headings[1].key.clone();
        let h3_key = open_document(&rt.state).cached_headings[2].key.clone();
        let inside = |row_rect: [f32; 4], elem_rect: [f32; 4]| {
            elem_rect[0] >= row_rect[0]
                && elem_rect[0] < row_rect[0] + row_rect[2]
                && elem_rect[1] >= row_rect[1]
                && elem_rect[1] < row_rect[1] + row_rect[3]
        };

        let elems_before = rt.elements();
        let h2_row_rect = elems_before
            .iter()
            .find(|e| e.key.as_deref() == Some(format!("minimap-row-{h2_key}").as_str()))
            .expect("H2 minimap row mounted")
            .rect;
        let h3_row_rect = elems_before
            .iter()
            .find(|e| e.key.as_deref() == Some(format!("minimap-row-{h3_key}").as_str()))
            .expect("H3 minimap row mounted")
            .rect;
        let h2_text_x = elems_before
            .iter()
            .find(|e| e.text.as_deref() == Some("Section") && inside(h2_row_rect, e.rect))
            .expect("H2 minimap text mounted")
            .rect[0];
        let h3_before_x = elems_before
            .iter()
            .find(|e| e.text.as_deref() == Some("Subsection A") && inside(h3_row_rect, e.rect))
            .expect("H3 minimap text mounted")
            .rect[0];
        assert!(
            h3_before_x > h2_text_x + 5.0,
            "expected H3 text ({h3_before_x}) indented past H2 text ({h2_text_x})"
        );

        click(&mut rt, &format!("minimap-row-{h3_key}"));

        let elems_after = rt.elements();
        let h3_row_after = elems_after
            .iter()
            .find(|e| e.key.as_deref() == Some(format!("minimap-row-{h3_key}").as_str()))
            .expect("H3 minimap row still mounted")
            .rect;
        let h3_after_x = elems_after
            .iter()
            .find(|e| e.text.as_deref() == Some("Subsection A") && inside(h3_row_after, e.rect))
            .expect("H3 minimap text still mounted")
            .rect[0];
        assert!(
            (h3_after_x - h3_before_x).abs() < 0.01,
            "H3 minimap text jumped horizontally from {h3_before_x} to {h3_after_x}"
        );
    }

    #[test]
    fn clicking_unfocused_rich_block_places_caret_at_clicked_position() {
        let md = "1. `msync(MS_INVALIDATE)` **按源码应该丢掉已装入的物理页，但在这台设备上返回 0、实际什么都没做。**\n";
        let path = temp_markdown("click-rich-caret", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let key = format!("rich-block-{id}");
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("unfocused rich block mounted")
            .rect;

        let click_x = rect[0] + rect[2] * 0.42;
        let click_y = rect[1] + rect[3] * 0.5;
        rt.pointer_down(click_x, click_y);
        rt.pointer_up(click_x, click_y);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.focused_block, Some(id));
        let edit = doc
            .blocks
            .with_block_by_id(id, doc.focused_block, |b| {
                b.rich_edit().expect("rich edit").clone()
            })
            .unwrap();
        assert_eq!(edit.anchor, edit.focus);
        let caret = edit.focus;
        let min_pos = "msync(MS_INVALIDATE) ".len();
        let max_pos = edit.text.find("但在这台设备上").unwrap();
        assert!(
            caret > min_pos && caret < max_pos,
            "expected caret strictly in the clicked middle region ({min_pos}..{max_pos}), got {caret} in {:?}",
            edit.text
        );

        rt.key(KeyEvent {
            key: Key::Text("X".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);

        let doc_after = open_document(&rt.state);
        let text_after = doc_after
            .blocks
            .with_block_by_id(id, doc_after.focused_block, |b| {
                b.rich_edit().expect("rich edit").text.clone()
            })
            .unwrap();
        assert_eq!(
            text_after.find('X'),
            Some(caret),
            "expected typed char inserted at clicked caret {caret}, got {:?}",
            text_after
        );
    }

    #[test]
    fn clicking_wrapped_unfocused_rich_block_distinguishes_lines() {
        let md = "This is a deliberately long paragraph containing many words so that it wraps cleanly onto at least two full lines and keeps plenty of horizontal content across the entire second line too.\n";
        let path = temp_markdown("click-wrapped-caret", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let key = format!("rich-block-{id}");
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("unfocused wrapped block mounted")
            .rect;
        assert!(
            rect[3] >= 40.0,
            "expected wrapped multi-line height, got {}",
            rect[3]
        );

        rt.pointer_down(rect[0] + rect[2] * 0.5, rect[1] + 10.0);
        rt.pointer_up(rect[0] + rect[2] * 0.5, rect[1] + 10.0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let caret_line1 = {
            let doc = open_document(&rt.state);
            doc.blocks
                .with_block_by_id(id, doc.focused_block, |b| {
                    b.rich_edit().expect("rich edit").focus
                })
                .unwrap()
        };

        rt.update(|s, tx| {
            if let Some(doc) = s.active_document_mut() {
                doc.clear_editor_focus();
            }
            tx.blur();
        });
        rt.frame(1.0 / 60.0);

        let rect2 = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("unfocused wrapped block remounted")
            .rect;
        rt.pointer_down(rect2[0] + rect2[2] * 0.35, rect2[1] + rect2[3] - 10.0);
        rt.pointer_up(rect2[0] + rect2[2] * 0.35, rect2[1] + rect2[3] - 10.0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let (caret_line2, text_len) = {
            let doc = open_document(&rt.state);
            doc.blocks
                .with_block_by_id(id, doc.focused_block, |b| {
                    let e = b.rich_edit().expect("rich edit");
                    (e.focus, e.text.len())
                })
                .unwrap()
        };

        assert!(
            0 < caret_line1 && caret_line1 < caret_line2 && caret_line2 < text_len,
            "expected 0 < {caret_line1} < {caret_line2} < {text_len}"
        );
    }

    #[test]
    fn clicking_unfocused_table_cell_places_caret_at_clicked_position() {
        let md = "| Item | Value |\n| --- | --- |\n| CPU | Cortex-A55, ARMv8-A, 4 cores, max 2.0GHz, current 1.8GHz |\n";
        let path = temp_markdown("click-table-caret", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let tid = open_document(&rt.state).blocks.id_at(0).unwrap();
        let cell_key = table::cell_key(tid, 1, 1);
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(cell_key.as_str()))
            .expect("unfocused table cell mounted")
            .rect;

        rt.pointer_down(rect[0] + rect[2] * 0.25, rect[1] + rect[3] * 0.5);
        rt.pointer_up(rect[0] + rect[2] * 0.25, rect[1] + rect[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        let (caret, len) = doc
            .blocks
            .with_block_by_id(tid, doc.focused_block, |b| {
                let EditorBlock::Table { table, .. } = b else {
                    panic!("expected table block");
                };
                let cell = table.cell(1, 1).expect("target cell");
                (cell.focus, cell.text.len())
            })
            .unwrap();
        assert!(
            0 < caret && caret < len,
            "expected table caret strictly inside cell (0..{len}), got {caret}"
        );
    }

    fn element_rect(rt: &mut Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("expected element {key:?} mounted"))
            .rect
    }

    fn send_key(rt: &mut Runtime<State>, ev: KeyEvent) {
        let mut handled = false;
        rt.update(|s, tx| handled = handle_key(s, &ev, tx));
        if !handled {
            rt.key(ev);
        }
    }

    #[test]
    fn dragging_from_focused_block_into_following_blocks_creates_multi_block_selection_and_copies()
    {
        let md = "First paragraph here.\n\nSecond paragraph here.\n\nThird paragraph here.\n";
        let path = temp_markdown("drag-focused-multi", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let (id0, id1, id2) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
            )
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        rt.pointer_down(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        rt.pointer_up(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(open_document(&rt.state).focused_block, Some(id0));

        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r1 = element_rect(&mut rt, &format!("rich-block-{id1}"));
        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));
        rt.pointer_down(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r1[0] + 60.0, r1[1] + r1[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let expected = {
            let doc = open_document(&rt.state);
            assert_eq!(doc.focused_block, None);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("expected block selection after cross-block drag");
            let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 2));
            let len0 = doc
                .blocks
                .with_block(0, doc.focused_block, |b| b.rich_edit().unwrap().text.len())
                .unwrap();
            let len2 = doc
                .blocks
                .with_block(2, doc.focused_block, |b| b.rich_edit().unwrap().text.len())
                .unwrap();
            assert!(0 < start_pt.offset && start_pt.offset < len0);
            assert!(0 < end_pt.offset && end_pt.offset < len2);
            selection::extract_selected_markdown(&doc.blocks, sel).unwrap()
        };

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        assert!(expected.contains("Second paragraph here."));
        let copied = cb.text();
        assert_eq!(
            copied.as_deref().map(String::as_str),
            Some(expected.as_str())
        );
    }

    #[test]
    fn dragging_from_unfocused_block_across_multiple_blocks_selects_and_deletes_merging_edges() {
        let md = "Alpha prefix trailing.\n\nMiddle block to delete.\n\nLeading third suffix.\n";
        let path = temp_markdown("drag-unfocused-delete", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let (id0, id1, id2) = {
            let doc = open_document(&rt.state);
            assert_eq!(doc.focused_block, None);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
            )
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r1 = element_rect(&mut rt, &format!("rich-block-{id1}"));
        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));

        rt.pointer_down(r0[0] + 60.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r1[0] + 60.0, r1[1] + r1[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let (expected_prefix, expected_suffix) = {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("expected block selection across 3 blocks");
            let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 2));
            let t0 = doc
                .blocks
                .with_block(0, doc.focused_block, |b| {
                    b.rich_edit().unwrap().text.clone()
                })
                .unwrap();
            let t2 = doc
                .blocks
                .with_block(2, doc.focused_block, |b| {
                    b.rich_edit().unwrap().text.clone()
                })
                .unwrap();
            (
                t0[..start_pt.offset].to_owned(),
                t2[end_pt.offset..].to_owned(),
            )
        };

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            },
        );
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.focused_block, Some(id0));
        let edit = doc
            .blocks
            .with_block(0, doc.focused_block, |b| b.rich_edit().unwrap().clone())
            .unwrap();
        assert_eq!(edit.text, format!("{expected_prefix}{expected_suffix}"));
        assert_eq!(edit.anchor, expected_prefix.len());
        assert_eq!(edit.focus, expected_prefix.len());
    }

    #[test]
    fn dragging_within_unfocused_block_selects_text_on_first_gesture() {
        let md = "Drag across this unfocused single paragraph.\n";
        let path = temp_markdown("drag-within-unfocused", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id0 = open_document(&rt.state).blocks.id_at(0).unwrap();
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));

        rt.pointer_down(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r0[0] + 160.0, r0[1] + r0[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r0[0] + 160.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.focused_block, Some(id0));
        let edit = doc
            .blocks
            .with_block(0, doc.focused_block, |b| b.rich_edit().unwrap().clone())
            .unwrap();
        assert!(
            edit.anchor < edit.focus,
            "expected non-empty selection, got {}..{}",
            edit.anchor,
            edit.focus
        );
    }

    #[test]
    fn shift_click_and_ctrl_a_select_across_multiple_blocks() {
        let md = "First block text.\n\nSecond block text.\n\nThird block text.\n";
        let path = temp_markdown("shift-click-ctrl-a", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let (id0, id2) = {
            let doc = open_document(&rt.state);
            (doc.blocks.id_at(0).unwrap(), doc.blocks.id_at(2).unwrap())
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        rt.pointer_down(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        rt.pointer_up(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(open_document(&rt.state).focused_block, Some(id0));

        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));
        rt.physical_input(rune::PhysicalInput::Modifiers(Mods {
            shift: true,
            ..Mods::default()
        }));
        rt.pointer_down(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.pointer_up(r2[0] + 60.0, r2[1] + r2[3] * 0.5);
        rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("Shift+Click should create cross-block selection");
            let ((start_idx, _), (end_idx, _)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 2));
        }

        // Clear and test double Cmd/Ctrl+A: first selects Block 0, second selects all blocks.
        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        rt.frame(1.0 / 60.0);
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        rt.pointer_down(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        rt.pointer_up(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let select_all = KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        send_key(&mut rt, select_all.clone());
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).selection, None);
        send_key(&mut rt, select_all);
        rt.frame(1.0 / 60.0);

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("second Cmd/Ctrl+A should select all blocks");
            let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
            let len2 = doc
                .blocks
                .with_block(2, doc.focused_block, |b| b.rich_edit().unwrap().text.len())
                .unwrap();
            assert_eq!((start_idx, start_pt.offset), (0, 0));
            assert_eq!((end_idx, end_pt.offset), (2, len2));
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("Replaced".into()),
                mods: Mods::default(),
            },
        );
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks.to_markdown().trim_end(), "Replaced");
    }

    #[test]
    fn focusing_rich_block_preserves_pixel_alignment_without_shift() {
        let md = "3. `msync(MS_INVALIDATE)` **按源码应该丢掉已装入的物理页，但在这台设备上返回 0、实际什么都没做。**\n";
        let path = temp_markdown("focus-pixel-alignment", md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let key = format!("rich-block-{id}");
        let rect_before = element_rect(&mut rt, &key);

        rt.pointer_down(
            rect_before[0] + rect_before[2] * 0.42,
            rect_before[1] + rect_before[3] * 0.5,
        );
        rt.pointer_up(
            rect_before[0] + rect_before[2] * 0.42,
            rect_before[1] + rect_before[3] * 0.5,
        );
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }

        assert_eq!(open_document(&rt.state).focused_block, Some(id));
        let rect_after = element_rect(&mut rt, &key);
        for i in 0..4 {
            assert!(
                (rect_before[i] - rect_after[i]).abs() < 0.01,
                "expected rect[{i}] unchanged on focus: before={rect_before:?}, after={rect_after:?}"
            );
        }
    }

    #[test]
    fn code_blocks_wrap_long_lines_in_preview_and_inline_editor_with_aligned_gutter() {
        let line1 = "func test() bool {";
        let line2 = "    fmt.Printf(\"  [INFO] mmap immediately reflects new data (no bug on this platform) - extra padding to guarantee soft wrap\\n\")";
        let line3 = format!("    url := \"https://example.com/{}\"", "a".repeat(120));
        let line4 = "    return true";
        let body = format!("{line1}\n{line2}\n{line3}\n{line4}");
        let md = format!("```go\n{body}\n```\n");
        let path = temp_markdown("code-block-wrap", &md);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let code_id = open_document(&rt.state).blocks.id_at(0).unwrap();
        let card_key = format!("code-block-{code_id}");
        let card_rect = element_rect(&mut rt, &card_key);
        assert!(
            rt.find("scroll-x").is_none(),
            "wrapped preview code block must not create horizontal scroll viewport"
        );
        let code_rect = element_rect(&mut rt, "code");
        assert!(
            code_rect[2] <= card_rect[2] + 0.5,
            "preview code rect {code_rect:?} must fit inside card rect {card_rect:?}"
        );
        assert!(
            code_rect[3] >= 6.0 * 20.0 - 0.5,
            "4 logical lines with 2 long lines must wrap to >= 6 visual rows, got height {}",
            code_rect[3]
        );

        click(&mut rt, &card_key);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let editor_key = format!("code-editor-{code_id}");
        assert!(rt.find(&editor_key).is_some());
        assert!(
            rt.find("scroll-x").is_none(),
            "wrapped inline code editor must not create horizontal scroll viewport"
        );
        let card_edit_rect = element_rect(&mut rt, &card_key);
        let input_rect = element_rect(&mut rt, "input");
        assert!(
            input_rect[2] <= card_edit_rect[2] + 0.5,
            "editor input {input_rect:?} must fit inside card {card_edit_rect:?}"
        );

        let gutter_text = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("gutter-numbers"))
            .and_then(|e| e.text)
            .expect("gutter-numbers mounted");
        assert!(
            gutter_text.contains("\n\n"),
            "expected continuation blank lines in wrapped gutter, got {gutter_text:?}"
        );
        assert!(
            gutter_text.ends_with("\n4"),
            "expected gutter to end with line 4, got {gutter_text:?}"
        );

        let line2_off = line1.len() + 1;
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.set_caret(line2_off);
            }
            doc.bump_block_rev(code_id);
        });
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }

        let active_line2 = element_rect(&mut rt, "active-line");
        let gutter_active_line2 = element_rect(&mut rt, "gutter-active-line");
        assert!(
            (gutter_active_line2[1] - active_line2[1]).abs() < 0.5
                && (gutter_active_line2[3] - active_line2[3]).abs() < 0.5,
            "gutter active band {gutter_active_line2:?} must match code active band {active_line2:?}"
        );
        assert!(
            active_line2[3] >= 2.0 * 20.0 - 0.5,
            "wrapped line 2 active band must span >= 2 visual rows, got {:?}",
            active_line2
        );

        let line4_off = body.rfind("return true").unwrap();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(edit) = find_code_block_mut(&mut doc.blocks, code_id) {
                edit.set_caret(line4_off);
            }
            doc.bump_block_rev(code_id);
        });
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }

        let active_line4 = element_rect(&mut rt, "active-line");
        assert!(
            (active_line4[3] - 20.0).abs() < 0.5,
            "unwrapped line 4 active band must be 1 visual row tall, got {:?}",
            active_line4
        );
        assert!(
            active_line4[1] >= active_line2[1] + active_line2[3] + 20.0 - 0.5,
            "line 4 active band {active_line4:?} must sit below wrapped line 2 {active_line2:?} and wrapped line 3"
        );

        click(&mut rt, "finish-code-edit");
        rt.frame(1.0 / 60.0);
        assert!(rt.find(&editor_key).is_none());
        assert!(rt.find("scroll-x").is_none());
    }

    #[test]
    fn dragging_across_table_and_into_table_top_row_selects_and_copies_markdown_and_html() {
        let md = concat!(
            "Intro paragraph.\n\n",
            "| Item | Value |\n",
            "|:--|:--|\n",
            "| CPU | Cortex-A55 |\n",
            "| RAM | 4GB |\n",
            "| FS | ext4 |\n\n",
            "Outro paragraph.\n"
        );
        let path = temp_markdown("drag-across-table", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (id0, id_tbl, id2) = {
            let doc = open_document(&rt.state);
            (
                doc.blocks.id_at(0).unwrap(),
                doc.blocks.id_at(1).unwrap(),
                doc.blocks.id_at(2).unwrap(),
            )
        };
        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r_tbl = element_rect(&mut rt, &format!("rich-table-{id_tbl}"));
        let r2 = element_rect(&mut rt, &format!("rich-block-{id2}"));

        // Case 1: drag from Block 0 across the entire Table into Block 2.
        rt.pointer_down(r0[0] + 20.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r_tbl[0] + 40.0, r_tbl[1] + r_tbl[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(r2[0] + 40.0, r2[1] + r2[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r2[0] + 40.0, r2[1] + r2[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .expect("expected cross-block selection spanning table");
            assert!(matches!(sel, selection::PreviewSelection::Blocks(_)));
            assert_eq!(
                sel.table_visual_for(&doc.blocks, 1, id_tbl),
                selection::TableVisualSelection::WholeBlock
            );
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let copied_md = cb.text().expect("copied markdown across table");
        assert!(copied_md.contains("| Item | Value |"), "got {copied_md:?}");
        assert!(copied_md.contains("| FS | ext4 |"), "got {copied_md:?}");
        let copied_html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            copied_html
                .as_deref()
                .is_some_and(|h| h.contains("<table>") && h.contains("<td>ext4</td>")),
            "expected semantic HTML table, got {copied_html:?}"
        );

        // Case 2: drag from Block 0 and stop strictly in the top row (well above vertical midpoint).
        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
        rt.frame(1.0 / 60.0);

        let r0 = element_rect(&mut rt, &format!("rich-block-{id0}"));
        let r_tbl = element_rect(&mut rt, &format!("rich-table-{id_tbl}"));
        let top_row_y = r_tbl[1] + 10.0;
        assert!(top_row_y < r_tbl[1] + r_tbl[3] * 0.25);

        rt.pointer_down(r0[0] + 20.0, r0[1] + r0[3] * 0.5);
        rt.pointer_move(r_tbl[0] + 40.0, top_row_y);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r_tbl[0] + 40.0, top_row_y);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .expect("stopping inside top row of table must still select it");
            assert_eq!(
                sel.table_visual_for(&doc.blocks, 1, id_tbl),
                selection::TableVisualSelection::WholeBlock
            );
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let top_copied = cb.text().expect("copied markdown when ending in top row");
        assert!(
            top_copied.contains("| Item | Value |"),
            "got {top_copied:?}"
        );
        assert!(top_copied.contains("| FS | ext4 |"), "got {top_copied:?}");
    }

    #[test]
    fn dragging_across_table_cells_selects_subtable_copies_and_clears() {
        let md = "| H1 | H2 |\n|:--|:--|\n| **a** | `b` |\n| c | d |\n";
        let path = temp_markdown("drag-table-cells", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state).blocks.id_at(0).unwrap();
        let w00 = element_rect(&mut rt, &format!("table-{tid}-wrap-0-0"));
        let w11 = element_rect(&mut rt, &format!("table-{tid}-wrap-1-1"));

        rt.pointer_down(w00[0] + w00[2] * 0.5, w00[1] + w00[3] * 0.5);
        rt.pointer_move(w11[0] + w11[2] * 0.5, w11[1] + w11[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(w11[0] + w11[2] * 0.5, w11[1] + w11[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            assert_eq!(
                doc.selection,
                Some(selection::PreviewSelection::TableCells(
                    selection::TableCellSelection {
                        block_id: tid,
                        anchor: (0, 0),
                        focus: (1, 1),
                    }
                ))
            );
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        assert_eq!(
            cb.text().as_deref().map(String::as_str),
            Some("| H1 | H2 |\n|:--|:--|\n| **a** | `b` |")
        );
        let html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            html.as_deref().is_some_and(|h| h.contains(
                "<table><thead><tr><th>H1</th><th>H2</th></tr></thead><tbody><tr><td><strong>a</strong></td><td><code>b</code></td></tr></tbody></table>"
            )),
            "unexpected subtable html: {html:?}"
        );

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            },
        );
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let doc = open_document(&rt.state);
        assert_eq!(doc.selection, None);
        assert_eq!(doc.blocks.len(), 1);
        doc.blocks.with_block(0, doc.focused_block, |b| {
            let EditorBlock::Table { table, .. } = b else {
                panic!("table block must remain");
            };
            assert_eq!(table.cell(0, 0).unwrap().text, "");
            assert_eq!(table.cell(1, 1).unwrap().text, "");
            assert_eq!(table.cell(2, 0).unwrap().text, "c");
            assert_eq!(table.cell(2, 1).unwrap().text, "d");
        });
    }

    #[test]
    fn dragging_out_of_table_into_adjacent_blocks_upgrades_to_multi_block_selection() {
        let md = "| H1 | H2 |\n|:--|:--|\n| a | b |\n\nParagraph below table.\n";
        let path = temp_markdown("drag-out-of-table", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (tid, pid) = {
            let doc = open_document(&rt.state);
            (doc.blocks.id_at(0).unwrap(), doc.blocks.id_at(1).unwrap())
        };
        let w00 = element_rect(&mut rt, &format!("table-{tid}-wrap-0-0"));
        let r_para = element_rect(&mut rt, &format!("rich-block-{pid}"));

        rt.pointer_down(w00[0] + w00[2] * 0.5, w00[1] + w00[3] * 0.5);
        rt.pointer_move(r_para[0] + 50.0, r_para[1] + r_para[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r_para[0] + 50.0, r_para[1] + r_para[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("dragging out of table should upgrade to Blocks selection");
            let ((start_idx, _), (end_idx, _)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 1));
            assert!(sel.covers_non_rich(&doc.blocks, 0));
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let copied = cb.text().expect("copied table + paragraph");
        assert!(copied.contains("| H1 | H2 |"), "got {copied:?}");
        assert!(copied.contains("Par"), "got {copied:?}");
    }

    #[test]
    fn table_copy_button_and_three_stage_ctrl_a_work() {
        let md = "Intro.\n\n| H1 | H2 |\n|:--|:--|\n| alpha | beta |\n\nOutro.\n";
        let path = temp_markdown("table-copy-3stage", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let tid = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &table::cell_key(tid, 1, 0));
        click(&mut rt, "table-copy");
        rt.frame(1.0 / 60.0);

        let copied = cb.text().expect("table-copy clipboard text");
        assert!(copied.contains("| H1 | H2 |"), "got {copied:?}");
        assert!(copied.contains("| alpha | beta |"), "got {copied:?}");
        let html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(html.as_deref().is_some_and(|h| h.contains("<table>")));

        // Re-focus cell (1, 0) and press Cmd/Ctrl+A 3 times: cell -> whole table -> whole doc.
        click(&mut rt, &table::cell_key(tid, 1, 0));
        let select_all = KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        // 1st press: inside cell only.
        send_key(&mut rt, select_all.clone());
        rt.frame(1.0 / 60.0);
        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.selection, None);
            assert_eq!(doc.focused_block, Some(tid));
            doc.blocks.with_block(1, doc.focused_block, |b| {
                let EditorBlock::Table { table, .. } = b else {
                    panic!("expected table");
                };
                assert_eq!(table.cell(1, 0).unwrap().range(), (0, "alpha".len()));
            });
        }

        // 2nd press: whole table.
        send_key(&mut rt, select_all.clone());
        rt.frame(1.0 / 60.0);
        assert_eq!(
            open_document(&rt.state).selection,
            Some(selection::PreviewSelection::TableCells(
                selection::TableCellSelection {
                    block_id: tid,
                    anchor: (0, 0),
                    focus: (1, 1),
                }
            ))
        );

        // 3rd press: whole document.
        send_key(&mut rt, select_all);
        rt.frame(1.0 / 60.0);
        let doc = open_document(&rt.state);
        let sel = doc
            .selection
            .and_then(|s| s.blocks_sel())
            .expect("3rd Cmd/Ctrl+A must select whole document");
        let ((start_idx, start_pt), (end_idx, end_pt)) = sel.ordered(&doc.blocks).unwrap();
        assert_eq!((start_idx, start_pt.offset), (0, 0));
        assert_eq!((end_idx, end_pt.offset), (2, "Outro.".len()));
    }

    #[test]
    fn single_rich_block_and_block_menu_copy_preserve_markdown_syntax() {
        let md = "Prefix **bold** and `code` suffix.\n\n| K | V |\n|:--|:--|\n| 1 | 2 |\n";
        let path = temp_markdown("single-and-menu-copy", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let id0 = open_document(&rt.state).blocks.id_at(0).unwrap();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.focus_rich_block(id0, None);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(id0) {
                let start = "Prefix ".len();
                let end = "Prefix bold and code".len();
                edit.set_selection(start, end);
                edit.focused = true;
            }
            doc.bump_block_rev(id0);
            tx.focus(format!("rich-block-{id0}"), false);
        });
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }

        rt.key(KeyEvent {
            key: Key::Command('c'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);

        assert_eq!(
            cb.text().as_deref().map(String::as_str),
            Some("**bold** and `code`")
        );
        let rich_html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            rich_html.as_deref().is_some_and(
                |h| h.contains("<strong>bold</strong>") && h.contains("<code>code</code>")
            ),
            "expected semantic inline html, got {rich_html:?}"
        );

        // Open block menu on the table (block 1) and click "Copy Markdown".
        click(&mut rt, "block-drag-1");
        assert!(rt.find("block-menu-copy").is_some());
        click(&mut rt, "block-menu-copy");
        rt.frame(1.0 / 60.0);

        assert_eq!(
            cb.text().as_deref().map(String::as_str),
            Some("| K | V |\n|:--|:--|\n| 1 | 2 |")
        );
        let tbl_html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            tbl_html.as_deref().is_some_and(|h| h.contains("<table>")),
            "expected table html from block-menu-copy, got {tbl_html:?}"
        );
    }

    #[test]
    fn dragging_from_code_block_into_paragraph_creates_multi_block_selection() {
        let md = "```rust\nlet x = 1;\n```\n\nParagraph after code.\n";
        let path = temp_markdown("drag-from-code", md);
        let mut rt = runtime();
        let cb = rune::clipboard::memory();
        rt.use_clipboard(&cb);
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let (cid, pid) = {
            let doc = open_document(&rt.state);
            (doc.blocks.id_at(0).unwrap(), doc.blocks.id_at(1).unwrap())
        };
        let r_code = element_rect(&mut rt, &format!("code-block-{cid}"));
        let r_para = element_rect(&mut rt, &format!("rich-block-{pid}"));

        rt.pointer_down(r_code[0] + 40.0, r_code[1] + r_code[3] * 0.5);
        rt.pointer_move(r_para[0] + 80.0, r_para[1] + r_para[3] * 0.5);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(r_para[0] + 80.0, r_para[1] + r_para[3] * 0.5);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        {
            let doc = open_document(&rt.state);
            assert_eq!(doc.active_code_block, None);
            let sel = doc
                .selection
                .and_then(|s| s.blocks_sel())
                .expect("dragging from code block into paragraph must create Blocks selection");
            let ((start_idx, _), (end_idx, _)) = sel.ordered(&doc.blocks).unwrap();
            assert_eq!((start_idx, end_idx), (0, 1));
            assert!(sel.covers_non_rich(&doc.blocks, 0));
        }

        send_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("c".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        );
        rt.frame(1.0 / 60.0);

        let copied = cb.text().expect("copied fenced code + paragraph");
        assert!(
            copied.contains("```rust\nlet x = 1;\n```"),
            "got {copied:?}"
        );
        assert!(copied.contains("Paragraph"), "got {copied:?}");
        let html = cb.content().and_then(|c| c.html().map(str::to_owned));
        assert!(
            html.as_deref()
                .is_some_and(|h| h.contains("<pre><code class=\"language-rust\">let x = 1;")),
            "expected pre/code html, got {html:?}"
        );
    }

    #[test]
    fn p0_config_persists_theme_language_fonts_outline_width_and_recent_across_restart() {
        let dir = std::env::temp_dir().join(format!("mdx-state-cfg-{}", std::process::id()));
        let cfg_path = dir.join("config.json");
        let doc_path = temp_markdown("persist-recent", "# Persisted\n");

        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.update(|s, tx| {
            s.load_config(cfg_path.clone(), Some(tx));
            load_file(s, &doc_path);
        });
        rt.frame(0.0);

        click(&mut rt, "settings-button");
        click(&mut rt, "theme-card-dark");
        click(&mut rt, "lang-en");
        click(&mut rt, "settings-close");

        click(&mut rt, "outline-toggle");
        let (hx, hy) = rt.find("outline-resize-handle").expect("resize handle");
        rt.pointer_down(hx, hy);
        rt.pointer_move(hx + 64.0, hy);
        rt.pointer_up(hx + 64.0, hy);
        rt.frame(1.0 / 60.0);
        let expected_outline_w = rt.state.outline_width;

        let mut restored = State::default();
        restored.load_config(cfg_path.clone(), None);
        assert_eq!(restored.appearance.theme, Theme::Dark);
        assert_eq!(restored.appearance.language, Language::En);
        assert_eq!(restored.outline_width, expected_outline_w);
        assert_eq!(restored.recent, vec![doc_path.clone()]);

        let _ = std::fs::remove_file(&doc_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p0_closing_dirty_tab_or_window_prompts_and_handles_cancel_discard_save() {
        let path = temp_markdown("dirty-close", "Initial\n");
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        rt.frame(0.0);

        // Make the loaded file tab dirty.
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.switch_to_source();
            doc.edit.text.push_str("Updated line\n");
            doc.update_dirty_flag();
            assert!(doc.is_dirty());
        });
        rt.frame(0.0);

        // 1. Cmd+W on dirty tab shows confirmation and Cancel preserves edits.
        assert!(dispatch_key(
            &mut rt,
            KeyEvent {
                key: Key::Text("w".into()),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
        ));
        assert!(rt.find("unsaved-confirm-cancel").is_some());
        assert!(rt.find("unsaved-confirm-discard").is_some());
        assert!(rt.find("unsaved-confirm-save").is_some());

        click(&mut rt, "unsaved-confirm-cancel");
        assert!(rt.find("unsaved-confirm-cancel").is_none());
        assert_eq!(rt.state.tabs.len(), 2);
        assert!(open_document(&rt.state).is_dirty());

        // 2. Window close / quit requests defer when dirty, close when clean.
        let mut close_resp = CloseResponse::Close;
        let mut quit_resp = QuitResponse::Quit;
        rt.update(|s, tx| {
            close_resp = handle_close_request(s, tx);
        });
        assert_eq!(close_resp, CloseResponse::Defer);
        rt.frame(0.0);
        assert!(rt.find("unsaved-confirm-save").is_some());

        // 3. Save saves dirty file to disk and proceeds; closing remaining clean tab works.
        click(&mut rt, "unsaved-confirm-cancel");
        rt.update(|s, tx| {
            quit_resp = handle_quit_request(s, tx);
        });
        assert_eq!(quit_resp, QuitResponse::Defer);
        rt.frame(0.0);
        click(&mut rt, "unsaved-confirm-cancel");

        close_active_tab_button(&mut rt);
        assert!(rt.find("unsaved-confirm-save").is_some());
        click(&mut rt, "unsaved-confirm-save");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "Initial\nUpdated line\n"
        );
        assert_eq!(rt.state.tabs.len(), 1);
        assert!(!rt.state.has_unsaved_documents());

        rt.update(|s, tx| {
            close_resp = handle_close_request(s, tx);
            quit_resp = handle_quit_request(s, tx);
        });
        assert_eq!(close_resp, CloseResponse::Close);
        assert_eq!(quit_resp, QuitResponse::Quit);

        // 4. Discard closes a dirty untitled document without saving.
        click(&mut rt, "new-tab-button");
        click(&mut rt, "new-document");
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.edit.insert("Scratch");
            doc.update_dirty_flag();
        });
        rt.frame(0.0);
        close_active_tab_button(&mut rt);
        assert!(rt.find("unsaved-confirm-discard").is_some());
        click(&mut rt, "unsaved-confirm-discard");
        assert_eq!(rt.state.tabs.len(), 1);
        assert!(!rt.state.has_unsaved_documents());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn p0_open_initial_paths_opens_multiple_cli_files_without_empty_tab() {
        let p1 = temp_markdown("cli-one", "# One\n");
        let p2 = temp_markdown("cli-two", "# Two\n");
        let mut s = State::default();
        open_initial_paths(
            &mut s,
            &[PathBuf::from("--nonexistent-flag"), p1.clone(), p2.clone()],
        );
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(
            s.tabs[0].as_document().and_then(OpenDocument::path),
            Some(p1.as_path())
        );
        assert_eq!(
            s.tabs[1].as_document().and_then(OpenDocument::path),
            Some(p2.as_path())
        );
        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
    }

    #[test]
    fn p0_save_as_binds_target_tab_deduplicates_open_tabs_and_preserves_file_on_write_error() {
        let out_a = std::env::temp_dir().join(format!("mdx-save-a-{}.md", std::process::id()));
        let path_b = temp_markdown("save-b", "Content B\n");
        let _ = std::fs::remove_file(&out_a);

        let mut rt = runtime();
        close_active_tab_button(&mut rt);

        // Tab A: untitled document with content A.
        click(&mut rt, "new-document");
        let tab_a_id = rt.state.active_tab().key_id();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.edit.insert("Content A\n");
            doc.update_dirty_flag();
        });

        // Tab B: loaded file with content B.
        rt.update(|s, _| load_file(s, &path_b));
        let tab_b_id = rt.state.active_tab().key_id();
        rt.frame(0.0);

        // Switch back to Tab A and trigger Save As.
        rt.update(|s, tx| {
            s.select_tab_by_id(&tab_a_id);
            request_save_as(s, tx);
        });
        assert!(rt.file_dialog().is_some());

        // Switch to Tab B while Save As dialog is open!
        rt.update(|s, _| s.select_tab_by_id(&tab_b_id));
        assert_eq!(rt.state.active_tab().key_id(), tab_b_id);

        rt.resolve_file_dialog(Some(out_a.clone())).unwrap();
        rt.frame(0.0);

        // Must have written Tab A's content, not Tab B's.
        assert_eq!(std::fs::read_to_string(&out_a).unwrap(), "Content A\n");
        assert_eq!(open_document(&rt.state).path(), Some(path_b.as_path()));

        // Saving Tab A over already-open path_b deduplicates Tab B.
        rt.update(|s, tx| {
            s.select_tab_by_id(&tab_a_id);
            request_save_as(s, tx);
        });
        rt.resolve_file_dialog(Some(path_b.clone())).unwrap();
        rt.frame(0.0);
        assert_eq!(rt.state.tabs.len(), 1);
        assert_eq!(std::fs::read_to_string(&path_b).unwrap(), "Content A\n");

        // Failing atomic write preserves existing file contents.
        let bad_target = path_b.join("cannot-create-inside-file.md");
        rt.update(|s, _| {
            let tab_id = s.active_tab().id;
            assert!(!write_document_to_path_for_tab(s, tab_id, bad_target));
            assert!(s.error.is_some());
        });
        assert_eq!(std::fs::read_to_string(&path_b).unwrap(), "Content A\n");

        let _ = std::fs::remove_file(&out_a);
        let _ = std::fs::remove_file(&path_b);
    }

    #[test]
    fn p0_window_size_and_maximized_persist_debounced_and_restore_on_startup() {
        let dir = std::env::temp_dir().join(format!("mdx-win-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        let env = Env {
            system_dark: false,
            scale: 2.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.update(|s, tx| s.load_config(cfg_path.clone(), Some(tx)));
        rt.frame(0.0);

        // Initial default size sync should not schedule a write.
        rt.update(|s, tx| {
            let changed = handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (2560, 1600),
                    scale: 2.0,
                    ..Default::default()
                },
                tx,
            );
            assert!(!changed);
        });
        assert_eq!(rt.state.window_size, Some(DEFAULT_WINDOW_SIZE));
        assert!(rt.state.window_config_save_at.is_none());
        assert!(settings::load_config_from(&cfg_path).is_none());

        // Dragging resize across multiple frames within 0.5s debounces disk writes.
        rt.frame(0.2);
        rt.update(|s, tx| {
            assert!(!handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (2100, 1350), // scale 1.5 -> (1400, 900)
                    scale: 1.5,
                    ..Default::default()
                },
                tx,
            ));
        });
        assert_eq!(rt.state.window_size, Some((1400.0, 900.0)));
        assert!(rt.state.window_config_save_at.is_some());

        rt.frame(0.3);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        assert!(rt.state.window_config_save_at.is_some());
        assert!(settings::load_config_from(&cfg_path).is_none());

        // Another resize resets the debounce timer.
        rt.update(|s, tx| {
            assert!(!handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3000, 1900), // scale 2.0 -> (1500, 950)
                    scale: 2.0,
                    ..Default::default()
                },
                tx,
            ));
        });
        rt.frame(0.3);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        assert!(settings::load_config_from(&cfg_path).is_none());

        // Advancing past debounce flushes to disk.
        rt.frame(0.25);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        assert!(rt.state.window_config_save_at.is_none());
        let saved = settings::load_config_from(&cfg_path).expect("debounced config saved");
        assert_eq!(saved.window_width, Some(1500.0));
        assert_eq!(saved.window_height, Some(950.0));
        assert!(!saved.window_maximized);
        assert_eq!(
            startup_window_config(Some(&saved)),
            ((1500.0, 950.0), false)
        );

        // Maximizing without OS restore rect keeps the last normal window size.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3840, 2100),
                    scale: 2.0,
                    maximized: true,
                    restore: None,
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1500.0, 950.0)));
        assert!(rt.state.window_maximized);

        // Maximizing with Windows restore rect adopts its logical restored size.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3840, 2100),
                    scale: 2.0,
                    maximized: true,
                    restore: Some(((100, 100), (2640, 1720))),
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1320.0, 860.0)));
        assert!(rt.state.window_maximized);

        // Minimizing (0x0) or entering full screen must not clobber saved bounds or maximized flag.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (0, 0),
                    scale: 2.0,
                    minimized: true,
                    maximized: false,
                    ..Default::default()
                },
                tx,
            );
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (3840, 2160),
                    scale: 2.0,
                    full_screen: true,
                    maximized: false,
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1320.0, 860.0)));
        assert!(rt.state.window_maximized);

        rt.frame(0.55);
        rt.update(|s, tx| {
            poll_app(s, tx.clock(), tx);
        });
        let saved_max = settings::load_config_from(&cfg_path).expect("maximized config saved");
        assert_eq!(
            startup_window_config(Some(&saved_max)),
            ((1320.0, 860.0), true)
        );

        // Restoring back to a normal window clears window_maximized.
        rt.update(|s, tx| {
            handle_window_placement(
                s,
                WindowPlacement {
                    content_size: (2400, 1500),
                    scale: 2.0,
                    maximized: false,
                    ..Default::default()
                },
                tx,
            );
        });
        assert_eq!(rt.state.window_size, Some((1200.0, 750.0)));
        assert!(!rt.state.window_maximized);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wayland_geometry_samples_and_window_size_sanitization() {
        let env = Env {
            system_dark: false,
            scale: 1.0,
        };
        let mut rt = Runtime::new(State::default(), view, DEFAULT_WINDOW_SIZE, env);
        rt.frame(0.0);

        rt.update(|s, tx| {
            s.config_path = Some(std::env::temp_dir().join("mdx-unused-wayland-test.json"));
            s.record_window_geometry_sample((1366, 768), 1.0, false, false, tx);
            assert_eq!(s.window_size, Some((1366.0, 768.0)));
            assert!(!s.window_maximized);

            // Maximizing preserves normal logical size and records maximized state.
            s.record_window_geometry_sample((2560, 1440), 1.0, true, false, tx);
            assert_eq!(s.window_size, Some((1366.0, 768.0)));
            assert!(s.window_maximized);

            // Full screen and zero sizes are ignored.
            s.record_window_geometry_sample((2560, 1440), 1.0, false, true, tx);
            s.record_window_geometry_sample((0, 0), 1.0, false, false, tx);
            assert_eq!(s.window_size, Some((1366.0, 768.0)));
            assert!(s.window_maximized);
        });

        assert_eq!(sanitize_window_size(None, Some(800.0)), None);
        assert_eq!(sanitize_window_size(Some(1000.0), None), None);
        assert_eq!(sanitize_window_size(Some(-10.0), Some(800.0)), None);
        assert_eq!(sanitize_window_size(Some(0.0), Some(800.0)), None);
        assert_eq!(sanitize_window_size(Some(f32::NAN), Some(800.0)), None);
        assert_eq!(
            sanitize_window_size(Some(1000.0), Some(f32::INFINITY)),
            None
        );
        assert_eq!(
            sanitize_window_size(Some(300.0), Some(200.0)),
            Some(MIN_WINDOW_SIZE)
        );
        assert_eq!(
            sanitize_window_size(Some(25_000.0), Some(30_000.0)),
            Some(MAX_WINDOW_SIZE)
        );

        let invalid_cfg = settings::PersistedConfig {
            window_width: Some(-100.0),
            window_height: Some(700.0),
            window_maximized: true,
            ..Default::default()
        };
        assert_eq!(
            startup_window_config(Some(&invalid_cfg)),
            (DEFAULT_WINDOW_SIZE, true)
        );
        assert_eq!(startup_window_config(None), (DEFAULT_WINDOW_SIZE, false));
    }

    #[test]
    fn p0_upgrade_changelog_dialog_shows_once_fits_viewports_and_dismisses() {
        let dir = std::env::temp_dir().join(format!("mdx-changelog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_path = dir.join("config.json");

        let pending = updater::PendingChangelog {
            from_version: Some("0.1.2".to_owned()),
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            notes: "## What's New\n\n- Remember window size\n- Show changelog after upgrade\n\n```rust\nprintln!(\"hello\");\n```".to_owned(),
            html_url: "https://github.com/kurerere/mdx/releases/tag/v0.2.0".to_owned(),
        };
        let initial_cfg = settings::PersistedConfig {
            last_seen_version: Some("0.1.2".to_owned()),
            pending_changelog: Some(pending.clone()),
            ..Default::default()
        };
        settings::save_config_to(&cfg_path, &initial_cfg).expect("save initial config");

        for vp in [DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE] {
            let mut state = State::default();
            state.load_config(cfg_path.clone(), None);
            let mut rt = Runtime::new(
                state,
                view,
                vp,
                Env {
                    system_dark: false,
                    scale: 2.0,
                },
            );
            rt.update(|s, tx| {
                if vp == DEFAULT_WINDOW_SIZE {
                    match s.consume_startup_changelog("0.2.0") {
                        updater::StartupChangelogAction::ShowImmediate(changelog) => {
                            s.updater.show_changelog(changelog, tx);
                        }
                        other => panic!("expected ShowImmediate, got {other:?}"),
                    }
                } else {
                    s.updater.show_changelog(pending.clone(), tx);
                }
            });
            rt.frame(1.0 / 60.0);

            let dialog = element_info(&rt, "changelog-dialog");
            assert_in_viewport(&dialog, vp);
            assert!(rt.find("changelog-notes").is_some());
            assert!(rt.find("changelog-open-release").is_some());
            assert!(rt.find("changelog-dismiss").is_some());

            // Shortcuts must be suppressed while changelog dialog is open.
            rt.update(|s, tx| {
                let intercepted = handle_key(
                    s,
                    &KeyEvent {
                        key: Key::Text(",".into()),
                        mods: Mods {
                            cmd: true,
                            ..Mods::default()
                        },
                    },
                    tx,
                );
                assert!(!intercepted);
                assert!(s.settings.is_none());
            });

            click(&mut rt, "changelog-dismiss");
            rt.frame(1.0 / 60.0);
            assert!(rt.find("changelog-dialog").is_none());
            assert!(!rt.state.updater.has_open_dialog());
        }

        // Persisted state should have cleared pending_changelog and updated last_seen_version.
        let reloaded_cfg = settings::load_config_from(&cfg_path).expect("reload config");
        assert_eq!(reloaded_cfg.last_seen_version.as_deref(), Some("0.2.0"));
        assert_eq!(reloaded_cfg.pending_changelog, None);

        // Next launch on the same version must not show changelog again.
        let mut second_launch = State::default();
        second_launch.load_config(cfg_path.clone(), None);
        assert_eq!(
            second_launch.consume_startup_changelog("0.2.0"),
            updater::StartupChangelogAction::None
        );

        // External upgrade (without pending_changelog) returns FetchRemoteTag and respects active dialogs.
        let ext_cfg = settings::PersistedConfig {
            last_seen_version: Some("0.1.2".to_owned()),
            pending_changelog: None,
            ..Default::default()
        };
        settings::save_config_to(&cfg_path, &ext_cfg).expect("save external upgrade config");
        let mut rt_ext = Runtime::new(
            State::default(),
            view,
            DEFAULT_WINDOW_SIZE,
            Env {
                system_dark: false,
                scale: 2.0,
            },
        );
        rt_ext.update(|s, tx| {
            s.load_config(cfg_path.clone(), Some(tx));
            assert_eq!(
                s.consume_startup_changelog("0.2.0"),
                updater::StartupChangelogAction::FetchRemoteTag {
                    from_version: "0.1.2".to_owned(),
                    version: "0.2.0".to_owned(),
                    tag: "v0.2.0".to_owned(),
                }
            );
            // Does not override an already open updater dialog.
            s.updater.set_available(scene_release_info());
            s.updater.dialog = Some(updater::UpdateDialogKind::ConfirmUpdate);
            s.updater.show_changelog_if_idle(pending.clone(), tx);
            assert!(s.updater.changelog.is_none());

            // Shows when idle.
            s.updater.dialog = None;
            s.updater.show_changelog_if_idle(pending.clone(), tx);
            assert_eq!(s.updater.changelog, Some(pending.clone()));
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn large_document_hot_paths_use_prefix_offsets_incremental_heading_and_deferred_dirty() {
        let mut md = String::new();
        for i in 0..250 {
            md.push_str(&format!("# Heading {i}\n\nParagraph body {i} line.\n\n"));
        }
        let mut doc = OpenDocument::file(md, PathBuf::from("large.md"));
        assert_eq!(doc.blocks.len(), 500);
        assert_eq!(doc.cached_row_offsets.len(), 501);
        let mut expected_sum = 0.0f32;
        for (i, h) in doc.cached_row_heights.iter().enumerate() {
            assert!((doc.cached_row_offsets[i] - expected_sum).abs() < 0.001);
            expected_sum += *h;
        }
        assert!((doc.cached_row_offsets[500] - expected_sum).abs() < 0.001);

        let target_id = doc.blocks.id_at(100).unwrap();
        let initial_struct_rev = doc.structure_rev;
        if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(target_id) {
            edit.text.push_str(" Updated");
        }
        doc.bump_block_rev(target_id);
        doc.refresh_single_block_metadata(target_id);
        doc.mark_blocks_modified();

        assert!(doc.is_dirty());
        assert!(doc.dirty_reconcile_pending);
        assert!(doc.structure_rev > initial_struct_rev);
        assert_eq!(doc.cached_headings[50].text, "Heading 50 Updated");

        doc.canvas_y = TITLEBAR_HEIGHT - doc.cached_row_offsets[100] - 10.0;
        assert!(doc.update_active_heading_from_scroll());
        assert_eq!(
            doc.active_heading.as_deref(),
            Some(doc.cached_headings[50].key.as_str())
        );

        let mut st = State {
            tabs: vec![Tab::document(1, doc)],
            active: 0,
            ..Default::default()
        };
        let mut tx = Tx::default();
        poll_app(&mut st, 1.0, &mut tx);
        assert!(open_document(&st).dirty_reconcile_pending);
        poll_app(&mut st, 1.0 + DIRTY_RECONCILE_DEBOUNCE_SECS + 0.05, &mut tx);
        assert!(!open_document(&st).dirty_reconcile_pending);
        assert!(open_document(&st).is_dirty());
    }

    #[test]
    fn document_undo_and_redo_work_across_typing_splits_selections_slash_tables_and_source() {
        let initial = "# Title\n\nFirst para\n\nSecond para\n\n| A | B |\n|:--|:--|\n| 1 | 2 |\n";
        let path = temp_markdown("undo-redo", initial);
        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        std::fs::remove_file(&path).unwrap();
        rt.frame(0.0);

        let send_undo = |rt: &mut Runtime<State>| {
            dispatch_key(
                rt,
                KeyEvent {
                    key: Key::Text("z".into()),
                    mods: Mods {
                        cmd: true,
                        ..Mods::default()
                    },
                },
            );
        };
        let send_redo = |rt: &mut Runtime<State>| {
            dispatch_key(
                rt,
                KeyEvent {
                    key: Key::Text("z".into()),
                    mods: Mods {
                        cmd: true,
                        shift: true,
                        ..Mods::default()
                    },
                },
            );
        };

        // 1. Typing burst in rich block -> undo -> redo -> undo clears dirty flag!
        let p1_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        click(&mut rt, &format!("rich-block-{p1_id}"));
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        for ch in ["!", "?"] {
            rt.key(KeyEvent {
                key: Key::Text(ch.into()),
                mods: Mods::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        assert!(open_document(&rt.state).is_dirty());
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("First para!?")
        );

        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert!(!open_document(&rt.state).is_dirty());

        send_redo(&mut rt);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("First para!?")
        );
        assert!(open_document(&rt.state).is_dirty());

        // 2. Enter split -> undo restores block count & content -> redo splits again.
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).blocks.len(), 5);
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).blocks.len(), 4);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("First para!?")
        );

        // 3. Multi-block selection delete -> undo -> redo.
        let p2_id = open_document(&rt.state).blocks.id_at(2).unwrap();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.selection = Some(selection::PreviewSelection::Blocks(
                selection::MultiBlockSelection {
                    anchor: selection::DocPoint {
                        block_id: p1_id,
                        offset: 6,
                    },
                    focus: selection::DocPoint {
                        block_id: p2_id,
                        offset: 6,
                    },
                },
            ));
            doc.delete_selection(tx);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(open_document(&rt.state).blocks.len(), 3);
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).blocks.len(), 4);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Second para")
        );

        // 4. Move, duplicate, delete, slash command -> undo restores cleanly.
        let before_struct = open_document(&rt.state).markdown_text();
        rt.update(|s, tx| {
            let doc = open_document_mut(s);
            doc.move_block_slot(1, 3);
            doc.duplicate_editor_block(1);
            doc.delete_editor_block(2);
            let id = doc.blocks.id_at(1).unwrap();
            doc.apply_slash_command(id, SlashCommand::Heading2, Language::En, tx);
        });
        assert_ne!(open_document(&rt.state).markdown_text(), before_struct);
        for _ in 0..4 {
            send_undo(&mut rt);
        }
        assert_eq!(open_document(&rt.state).markdown_text(), before_struct);

        // 5. Table cell edit & add row -> undo -> redo.
        let tid = open_document(&rt.state).blocks.first_table_id().unwrap();
        click(&mut rt, &table::cell_key(tid, 1, 0));
        rt.key(KeyEvent {
            key: Key::Text("9".into()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "table-add-row");
        assert!(open_document(&rt.state).markdown_text().contains("|  |  |"));
        send_undo(&mut rt);
        assert!(!open_document(&rt.state).markdown_text().contains("|  |  |"));
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), before_struct);
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert!(!open_document(&rt.state).is_dirty());

        // 6. Source mode undo / redo.
        click(&mut rt, "mode-toggle");
        assert_eq!(open_document(&rt.state).mode, DocumentMode::Source);
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            doc.ensure_source_snapshot();
            doc.edit.text.push_str("\nAppended line\n");
            doc.commit_source_snapshot();
        });
        assert!(open_document(&rt.state).is_dirty());
        send_undo(&mut rt);
        assert_eq!(open_document(&rt.state).markdown_text(), initial);
        assert!(!open_document(&rt.state).is_dirty());
        send_redo(&mut rt);
        assert!(
            open_document(&rt.state)
                .markdown_text()
                .contains("Appended line")
        );
    }

    #[test]
    fn crlf_line_endings_survive_preview_edits_and_atomic_save() {
        let crlf_initial = "# Title\r\n\r\nFirst line.\r\n\r\nSecond line.\r\n";
        let path = temp_markdown("crlf-save", crlf_initial);
        std::fs::write(&path, crlf_initial).unwrap();

        let mut rt = runtime();
        rt.update(|s, _| load_file(s, &path));
        assert_eq!(open_document(&rt.state).line_ending, LineEnding::CrLf);
        assert!(!open_document(&rt.state).is_dirty());

        let first_id = open_document(&rt.state).blocks.id_at(1).unwrap();
        rt.update(|s, _| {
            let doc = open_document_mut(s);
            if let Some(EditorBlock::Rich { edit, .. }) = doc.blocks.materialize_by_id_mut(first_id)
            {
                edit.text.push_str(" Edited.");
            }
            doc.bump_block_rev(first_id);
            doc.mark_blocks_modified();
        });
        assert!(open_document(&rt.state).is_dirty());

        rt.update(|s, _| write_document_to_path(s, path.clone()));
        assert!(!open_document(&rt.state).is_dirty());

        let saved_bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let saved_text = String::from_utf8(saved_bytes).unwrap();
        assert_eq!(
            saved_text,
            "# Title\r\n\r\nFirst line. Edited.\r\n\r\nSecond line.\r\n"
        );
        for (idx, b) in saved_text.as_bytes().iter().enumerate() {
            if *b == b'\n' {
                assert!(idx > 0 && saved_text.as_bytes()[idx - 1] == b'\r');
            }
        }
    }
}
