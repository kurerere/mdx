use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rune::{El, Key, ScrollSpec, TextEdit, Tx, col, icon, row, text, text_input};
use rune_kit::{Dialog, Keybind, KeybindVariant, Kit, ScrollBar, glyphs};

use crate::app::{OverlayKind, State, file_name, load_file};
use crate::folder_tree::MAX_INDEXED_FILES;
use crate::i18n::{self, strings};
use crate::shortcuts::ShortcutAction;
use crate::ui::{horizontal_rule, scaled_row_height};

pub(crate) const MAX_VISIBLE_RESULTS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandPaletteMode {
    Files,
    Commands,
}

#[derive(Clone, Debug)]
pub(crate) struct CommandPaletteState {
    pub(crate) query: TextEdit,
    pub(crate) selected: usize,
}

impl CommandPaletteState {
    pub(crate) fn new(mode: CommandPaletteMode) -> Self {
        let mut query = match mode {
            CommandPaletteMode::Files => TextEdit::new(""),
            CommandPaletteMode::Commands => {
                let mut q = TextEdit::new(">");
                q.set_caret(1);
                q
            }
        };
        query.focused = true;
        Self { query, selected: 0 }
    }

    pub(crate) fn mode(&self) -> CommandPaletteMode {
        if self.query.text.starts_with('>') {
            CommandPaletteMode::Commands
        } else {
            CommandPaletteMode::Files
        }
    }

    pub(crate) fn filter_query(&self) -> &str {
        if let Some(rest) = self.query.text.strip_prefix('>') {
            rest.trim()
        } else {
            self.query.text.trim()
        }
    }

    pub(crate) fn set_mode(&mut self, mode: CommandPaletteMode) {
        let current = self.mode();
        if current == mode {
            return;
        }
        let body = self.filter_query().to_owned();
        let next_text = match mode {
            CommandPaletteMode::Files => body,
            CommandPaletteMode::Commands => {
                if body.is_empty() {
                    ">".to_owned()
                } else {
                    format!(">{body}")
                }
            }
        };
        let end = next_text.len();
        self.query.text = next_text;
        self.query.set_caret(end);
        self.selected = 0;
    }

    pub(crate) fn toggle_mode(&mut self) {
        let next = match self.mode() {
            CommandPaletteMode::Files => CommandPaletteMode::Commands,
            CommandPaletteMode::Commands => CommandPaletteMode::Files,
        };
        self.set_mode(next);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileItemSource {
    Recent,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteItem {
    OpenTab {
        tab_idx: usize,
        tab_id: u64,
        title: String,
        subtitle: String,
        is_dirty: bool,
        is_active: bool,
    },
    File {
        path: PathBuf,
        title: String,
        subtitle: String,
        source: FileItemSource,
    },
    Command {
        action: ShortcutAction,
        label: String,
        group_label: String,
    },
}

impl PaletteItem {
    pub(crate) fn row_key(&self) -> String {
        match self {
            Self::OpenTab { tab_id, .. } => format!("palette-tab-{tab_id}"),
            Self::File { path, .. } => format!("palette-file-{}", path.to_string_lossy()),
            Self::Command { action, .. } => format!("palette-cmd-{}", action.id()),
        }
    }
}

#[inline]
fn is_boundary_byte(b: u8) -> bool {
    matches!(b, b'/' | b'\\' | b'-' | b'_' | b'.' | b' ')
}

#[inline]
fn is_boundary_char(c: char) -> bool {
    matches!(c, '/' | '\\' | '-' | '_' | '.' | ' ')
}

/// Fast case-insensitive fuzzy matcher.
/// Uses a zero-allocation ASCII fast path and falls back to Unicode char matching.
pub(crate) fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let query = query.trim();
    if query.is_empty() {
        return Some(0);
    }
    if candidate.is_empty() {
        return None;
    }

    if query.is_ascii() && candidate.is_ascii() {
        return fuzzy_score_ascii(query.as_bytes(), candidate.as_bytes());
    }
    fuzzy_score_unicode(query, candidate)
}

fn fuzzy_score_ascii(q: &[u8], c: &[u8]) -> Option<i32> {
    if q.len() > c.len() {
        return None;
    }

    let mut score: i32 = 0;
    let mut qi = 0usize;
    let mut last_match: Option<usize> = None;
    let mut first_match: Option<usize> = None;

    for (ci, &cb) in c.iter().enumerate() {
        if cb.eq_ignore_ascii_case(&q[qi]) {
            if first_match.is_none() {
                first_match = Some(ci);
            }
            score += 10;
            if let Some(prev) = last_match {
                if ci == prev + 1 {
                    score += 18;
                } else {
                    score -= ((ci - prev - 1) as i32).min(12);
                }
            }
            if ci == 0
                || is_boundary_byte(c[ci - 1])
                || (c[ci - 1].is_ascii_lowercase() && cb.is_ascii_uppercase())
            {
                score += 24;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == q.len() {
                break;
            }
        }
    }

    if qi < q.len() {
        return None;
    }

    if c.len() == q.len() {
        score += 200;
    } else if first_match == Some(0) && last_match == Some(q.len() - 1) {
        score += 120;
    }
    score -= (c.len() as i32).min(120) / 4;
    score -= (first_match.unwrap_or(0) as i32).min(40);
    Some(score)
}

fn fuzzy_score_unicode(query: &str, candidate: &str) -> Option<i32> {
    let q_chars: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let c_orig: Vec<char> = candidate.chars().collect();
    let c_lower: Vec<char> = c_orig
        .iter()
        .map(|&ch| ch.to_lowercase().next().unwrap_or(ch))
        .collect();
    if q_chars.len() > c_lower.len() {
        return None;
    }

    let mut score: i32 = 0;
    let mut qi = 0usize;
    let mut last_match: Option<usize> = None;
    let mut first_match: Option<usize> = None;

    for (ci, &ch) in c_lower.iter().enumerate() {
        if ch == q_chars[qi] {
            if first_match.is_none() {
                first_match = Some(ci);
            }
            score += 10;
            if let Some(prev) = last_match {
                if ci == prev + 1 {
                    score += 18;
                } else {
                    score -= ((ci - prev - 1) as i32).min(12);
                }
            }
            if ci == 0
                || is_boundary_char(c_orig[ci - 1])
                || (c_orig[ci - 1].is_lowercase() && c_orig[ci].is_uppercase())
            {
                score += 24;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == q_chars.len() {
                break;
            }
        }
    }

    if qi < q_chars.len() {
        return None;
    }

    if c_lower.len() == q_chars.len() {
        score += 200;
    } else if first_match == Some(0) && last_match == Some(q_chars.len() - 1) {
        score += 120;
    }
    score -= (c_lower.len() as i32).min(120) / 4;
    score -= (first_match.unwrap_or(0) as i32).min(40);
    Some(score)
}

fn score_file_candidate(query: &str, title: &str, full_rel_path: &str) -> Option<i32> {
    let mut best = fuzzy_score(query, title).map(|s| s + 60);
    if !full_rel_path.is_empty()
        && full_rel_path != title
        && let Some(rel_score) = fuzzy_score(query, full_rel_path)
    {
        best = Some(best.map_or(rel_score, |b| b.max(rel_score)));
    }
    best
}

fn score_command_candidate(query: &str, label: &str, group_label: &str) -> Option<i32> {
    let mut best = fuzzy_score(query, label).map(|s| s + 60);
    if let Some(g) = fuzzy_score(query, group_label) {
        best = Some(best.map_or(g, |b| b.max(g)));
    }
    if best.is_none() {
        let combined = format!("{group_label} {label}");
        if let Some(comb) = fuzzy_score(query, &combined) {
            best = Some(comb);
        }
    }
    best
}

fn display_dir_for_path(path: &Path, root: Option<&Path>) -> String {
    if let Some(root) = root
        && let Ok(rel) = path.strip_prefix(root)
    {
        if let Some(parent) = rel.parent() {
            let mut parts = Vec::new();
            for comp in parent.components() {
                let s = comp.as_os_str().to_string_lossy();
                if !s.is_empty() && s != "." {
                    parts.push(s.into_owned());
                }
            }
            return parts.join("/");
        }
        return String::new();
    }
    path.parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn relative_dir_from_rel_path(rel_path: &str) -> &str {
    match rel_path.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

pub(crate) fn palette_items(
    s: &State,
    mode: CommandPaletteMode,
    filter_query: &str,
) -> Vec<PaletteItem> {
    let lang = s.appearance.language;
    let query = filter_query.trim();

    match mode {
        CommandPaletteMode::Commands => {
            let mut scored: Vec<(i32, usize, PaletteItem)> = Vec::new();
            for (idx, &action) in ShortcutAction::ALL.iter().enumerate() {
                if !crate::input::is_shortcut_action_available(s, action) {
                    continue;
                }
                let label = action.label(lang).to_owned();
                let group_label = action.group().label(lang).to_owned();
                let score = if query.is_empty() {
                    0
                } else {
                    let Some(sc) = score_command_candidate(query, &label, &group_label) else {
                        continue;
                    };
                    sc
                };
                scored.push((
                    score,
                    idx,
                    PaletteItem::Command {
                        action,
                        label,
                        group_label,
                    },
                ));
            }
            if !query.is_empty() {
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            }
            scored
                .into_iter()
                .take(MAX_VISIBLE_RESULTS)
                .map(|(_, _, item)| item)
                .collect()
        }
        CommandPaletteMode::Files => {
            let root = s.folder_tree.root.as_deref();
            let mut seen_paths: HashSet<PathBuf> = HashSet::new();
            let mut scored: Vec<(i32, u8, usize, PaletteItem)> = Vec::new();
            let mut order = 0usize;

            // 1. Open document tabs (always deduplicated first so open tabs activate in-place).
            for (tab_idx, tab) in s.tabs.iter().enumerate() {
                let Some(doc) = tab.as_document() else {
                    continue;
                };
                let title = tab.title(lang);
                let subtitle = doc
                    .path()
                    .map(|p| display_dir_for_path(p, root))
                    .unwrap_or_default();
                if let Some(p) = doc.path() {
                    seen_paths.insert(p.to_path_buf());
                    if p.is_relative()
                        && let Some(r) = root
                    {
                        seen_paths.insert(r.join(p));
                    }
                }
                if let Some(cp) = doc.canonical_path() {
                    seen_paths.insert(cp.to_path_buf());
                }
                let score = if query.is_empty() {
                    0
                } else {
                    let full_rel = if subtitle.is_empty() {
                        title.clone()
                    } else {
                        format!("{subtitle}/{title}")
                    };
                    let Some(sc) = score_file_candidate(query, &title, &full_rel) else {
                        continue;
                    };
                    sc + 25
                };
                scored.push((
                    score,
                    0,
                    order,
                    PaletteItem::OpenTab {
                        tab_idx,
                        tab_id: tab.id,
                        title,
                        subtitle,
                        is_dirty: doc.is_dirty(),
                        is_active: tab_idx == s.active,
                    },
                ));
                order += 1;
            }

            // 2. Recent files (deduplicated against open tabs).
            for path in &s.recent {
                if seen_paths.contains(path) {
                    continue;
                }
                seen_paths.insert(path.clone());
                let title = file_name(path);
                let subtitle = display_dir_for_path(path, root);
                let score = if query.is_empty() {
                    0
                } else {
                    let full_rel = if subtitle.is_empty() {
                        title.clone()
                    } else {
                        format!("{subtitle}/{title}")
                    };
                    let Some(sc) = score_file_candidate(query, &title, &full_rel) else {
                        continue;
                    };
                    sc + 10
                };
                scored.push((
                    score,
                    1,
                    order,
                    PaletteItem::File {
                        path: path.clone(),
                        title,
                        subtitle,
                        source: FileItemSource::Recent,
                    },
                ));
                order += 1;
            }

            // 3. Recursively indexed folder files (deduplicated against open tabs & recent).
            // Folder entries are already unique from scan_recursive_files, so avoid inserting
            // every entry into `seen_paths` on the hot filtering path.
            for entry in s.folder_tree.indexed_files() {
                if !seen_paths.is_empty()
                    && (seen_paths.contains(&entry.path)
                        || entry
                            .canonical_path
                            .as_ref()
                            .is_some_and(|cp| seen_paths.contains(cp)))
                {
                    continue;
                }
                if query.is_empty() {
                    if scored.len() >= MAX_VISIBLE_RESULTS {
                        break;
                    }
                    let subtitle = relative_dir_from_rel_path(&entry.relative_path);
                    scored.push((
                        0,
                        2,
                        order,
                        PaletteItem::File {
                            path: entry.path.clone(),
                            title: entry.file_name.clone(),
                            subtitle: subtitle.to_owned(),
                            source: FileItemSource::Folder,
                        },
                    ));
                    order += 1;
                } else if let Some(sc) =
                    score_file_candidate(query, &entry.file_name, &entry.relative_path)
                {
                    let subtitle = relative_dir_from_rel_path(&entry.relative_path);
                    scored.push((
                        sc,
                        2,
                        order,
                        PaletteItem::File {
                            path: entry.path.clone(),
                            title: entry.file_name.clone(),
                            subtitle: subtitle.to_owned(),
                            source: FileItemSource::Folder,
                        },
                    ));
                    order += 1;
                }
            }

            if !query.is_empty() {
                scored.sort_by(|a, b| {
                    b.0.cmp(&a.0)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                });
            }
            scored
                .into_iter()
                .take(MAX_VISIBLE_RESULTS)
                .map(|(_, _, _, item)| item)
                .collect()
        }
    }
}

pub(crate) fn execute_palette_item(s: &mut State, item: PaletteItem, tx: &mut Tx) {
    match item {
        PaletteItem::OpenTab { tab_idx, .. } => {
            s.command_palette = None;
            s.clear_overlay_focus(OverlayKind::CommandPalette);
            if tab_idx < s.tabs.len() {
                s.tab_context_menu = None;
                s.outline_drag = None;
                s.outline_minimap_open = false;
                s.commit_active_document_block();
                s.active = tab_idx;
                s.sync_active_document_text_scale();
                s.sync_auto_folder_root();
            }
        }
        PaletteItem::File { path, .. } => {
            s.command_palette = None;
            s.clear_overlay_focus(OverlayKind::CommandPalette);
            load_file(s, &path);
        }
        PaletteItem::Command { action, .. } => match action {
            ShortcutAction::QuickSwitcher => {
                if let Some(palette) = &mut s.command_palette {
                    palette.set_mode(CommandPaletteMode::Files);
                    palette.query.focused = true;
                } else {
                    s.open_command_palette(CommandPaletteMode::Files, tx);
                }
                s.ensure_recursive_file_index();
                tx.focus("command-palette-input", false);
            }
            ShortcutAction::CommandPalette => {
                if let Some(palette) = &mut s.command_palette {
                    palette.set_mode(CommandPaletteMode::Commands);
                    palette.query.focused = true;
                } else {
                    s.open_command_palette(CommandPaletteMode::Commands, tx);
                }
                tx.focus("command-palette-input", false);
            }
            _ => {
                s.command_palette = None;
                let prev_focus = s.remove_overlay_focus(OverlayKind::CommandPalette);
                crate::input::dispatch_shortcut_action(s, action, tx);
                let preserves_previous_focus = matches!(
                    action,
                    ShortcutAction::ZoomIn
                        | ShortcutAction::ZoomOut
                        | ShortcutAction::ZoomReset
                        | ShortcutAction::ToggleSidebar
                        | ShortcutAction::ToggleOutline
                        | ShortcutAction::ToggleFocusMode
                        | ShortcutAction::ToggleTypewriterMode
                        | ShortcutAction::Save
                        | ShortcutAction::ExportHtml
                        | ShortcutAction::ExportPdf
                        | ShortcutAction::Print
                        | ShortcutAction::CopyAsHtml
                        | ShortcutAction::CopyAsMarkdown
                        | ShortcutAction::Reload
                );
                if preserves_previous_focus
                    && s.settings.is_none()
                    && s.unsaved_confirm.is_none()
                    && s.save_conflict.is_none()
                    && s.command_palette.is_none()
                    && let Some(entry) = prev_focus
                {
                    s.focus_validated_target(entry.trigger_key, entry.keyboard, tx);
                }
            }
        },
    }
}

pub(crate) fn command_palette_overlay(
    s: &State,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
) {
    let Some(palette) = &s.command_palette else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let mode = palette.mode();
    let items = palette_items(s, mode, palette.filter_query());
    let selected = if items.is_empty() {
        0
    } else {
        palette.selected.min(items.len() - 1)
    };

    let dialog_w = 560.0_f32.min((viewport[0] - 32.0).max(320.0));
    let hairline = crate::ui::control_border(k);
    let active_bg = k.alpha(c.text_base, if k.dark { 0.11 } else { 0.06 });
    let badge_bg = k.alpha(c.text_base, if k.dark { 0.09 } else { 0.05 });
    let open_badge_bg = k.alpha(c.text_accent, if k.dark { 0.18 } else { 0.11 });

    let placeholder = match mode {
        CommandPaletteMode::Files => t.palette_files_placeholder,
        CommandPaletteMode::Commands => t.palette_commands_placeholder,
    };

    let search = scaled_row_height(
        text_input(&palette.query, k.ty.ui)
            .single_line()
            .key("command-palette-input")
            .label(match mode {
                CommandPaletteMode::Files => t.shortcut_quick_switcher,
                CommandPaletteMode::Commands => t.shortcut_command_palette,
            })
            .grow(1.0)
            .min_w(0.0),
        k,
        36.0,
        4.0,
    )
    .px(4.0)
    .color(c.text_base)
    .caret(c.text_base, k.selection())
    .placeholder(placeholder, c.text_faint)
    .on_edit(|s: &mut State| {
        &mut s
            .command_palette
            .as_mut()
            .expect("command palette missing")
            .query
    })
    .on_focus_change(|s: &mut State, focused, _| {
        if let Some(palette) = &mut s.command_palette {
            palette.query.focused = focused;
        }
    })
    .on_input_change(|s: &mut State, _| {
        if let Some(palette) = &mut s.command_palette {
            palette.selected = 0;
            if palette.mode() == CommandPaletteMode::Files {
                s.ensure_recursive_file_index();
            }
        }
    })
    .on_input_key(|s: &mut State, ev, tx| {
        if ev.key == Key::Tab && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
            if let Some(palette) = &mut s.command_palette {
                palette.toggle_mode();
                if palette.mode() == CommandPaletteMode::Files {
                    s.ensure_recursive_file_index();
                }
            }
            return true;
        }
        if ev.key == Key::Escape {
            s.dismiss_command_palette(tx);
            return true;
        }
        let items = s
            .command_palette
            .as_ref()
            .map(|p| palette_items(s, p.mode(), p.filter_query()))
            .unwrap_or_default();
        let count = items.len();
        match ev.key {
            Key::Down => {
                if count > 0
                    && let Some(palette) = &mut s.command_palette
                {
                    palette.selected = (palette.selected + 1) % count;
                    let key = items[palette.selected].row_key();
                    tx.scroll_into_view_in("command-palette-list", key);
                }
                true
            }
            Key::Up => {
                if count > 0
                    && let Some(palette) = &mut s.command_palette
                {
                    palette.selected = if palette.selected == 0 {
                        count - 1
                    } else {
                        palette.selected - 1
                    };
                    let key = items[palette.selected].row_key();
                    tx.scroll_into_view_in("command-palette-list", key);
                }
                true
            }
            _ => false,
        }
    })
    .on_submit(|s: &mut State, tx| {
        let picked = s.command_palette.as_ref().and_then(|p| {
            let list = palette_items(s, p.mode(), p.filter_query());
            if list.is_empty() {
                None
            } else {
                Some(list[p.selected.min(list.len() - 1)].clone())
            }
        });
        if let Some(item) = picked {
            execute_palette_item(s, item, tx);
        }
    });

    let mode_pill = |target_mode: CommandPaletteMode, label: &'static str, key: &'static str| {
        let active = mode == target_mode;
        let pill = row()
            .key(key)
            .px(8.0)
            .py(3.0)
            .radius(5.0)
            .center_y()
            .fill(if active {
                active_bg
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(c.hover)
            .child(
                text(label)
                    .font(k.ty.small_medium)
                    .color(if active { c.text_base } else { c.text_muted })
                    .a11y_hidden(),
            );
        crate::ui::accessible_option_button(
            pill,
            label,
            active,
            true,
            k,
            move |s: &mut State, tx: &mut Tx| {
                if let Some(palette) = &mut s.command_palette {
                    palette.set_mode(target_mode);
                    palette.query.focused = true;
                }
                if target_mode == CommandPaletteMode::Files {
                    s.ensure_recursive_file_index();
                }
                tx.focus("command-palette-input", false);
            },
        )
    };

    let mode_switcher = row()
        .gap(2.0)
        .padding(2.0)
        .radius(7.0)
        .fill(badge_bg)
        .center_y()
        .child(mode_pill(
            CommandPaletteMode::Files,
            t.palette_files_mode,
            "palette-mode-files",
        ))
        .child(mode_pill(
            CommandPaletteMode::Commands,
            t.palette_commands_mode,
            "palette-mode-commands",
        ));

    let header = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .child(icon(k.glyph.search, 15.0).color(c.text_muted).a11y_hidden())
        .child(search)
        .child(mode_switcher);

    let mut list = col().w_full().gap(2.0);
    if items.is_empty() {
        let empty_msg = match mode {
            CommandPaletteMode::Files => t.palette_no_files,
            CommandPaletteMode::Commands => t.palette_no_commands,
        };
        list = list.child(
            row()
                .w_full()
                .px(12.0)
                .py(24.0)
                .center()
                .child(text(empty_msg).font(k.ty.ui_compact).color(c.text_faint)),
        );
    } else {
        for (idx, item) in items.iter().enumerate() {
            let is_selected = idx == selected;
            let row_key = item.row_key();
            let item_clone = item.clone();
            let (a11y_label, row_el) = match item {
                PaletteItem::OpenTab {
                    title,
                    subtitle,
                    is_dirty,
                    ..
                } => {
                    let mut left = row().grow(1.0).min_w(0.0).center_y().gap(8.0).child(
                        icon(&glyphs::FILE_TEXT, 14.0)
                            .color(if is_selected {
                                c.text_accent
                            } else {
                                c.text_muted
                            })
                            .a11y_hidden(),
                    );
                    let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(6.0)
                            .child(
                                text(title.clone())
                                    .font(k.ty.ui_compact)
                                    .color(c.text_base)
                                    .truncate()
                                    .a11y_hidden(),
                            )
                            .children(is_dirty.then(|| {
                                row()
                                    .w(6.0)
                                    .h(6.0)
                                    .radius(3.0)
                                    .fill(c.text_accent)
                                    .a11y_hidden()
                            })),
                    );
                    if !subtitle.is_empty() {
                        text_col = text_col.child(
                            text(subtitle.clone())
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .truncate()
                                .a11y_hidden(),
                        );
                    }
                    left = left.child(text_col);

                    let badge = row().px(6.0).py(2.0).radius(4.0).fill(open_badge_bg).child(
                        text(t.palette_open_badge)
                            .font(k.ty.small_medium)
                            .color(c.text_accent)
                            .a11y_hidden(),
                    );
                    let r = scaled_row_height(row().key(row_key).w_full(), k, 36.0, 4.0)
                        .px(10.0)
                        .py(4.0)
                        .center_y()
                        .justify_between()
                        .gap(10.0)
                        .radius(6.0)
                        .hover(c.hover)
                        .press(c.pressed)
                        .child(left)
                        .child(badge);
                    (format!("{title} ({})", t.palette_open_badge), r)
                }
                PaletteItem::File {
                    title,
                    subtitle,
                    source,
                    ..
                } => {
                    let mut left = row().grow(1.0).min_w(0.0).center_y().gap(8.0).child(
                        icon(&glyphs::FILE_TEXT, 14.0)
                            .color(c.text_muted)
                            .a11y_hidden(),
                    );
                    let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
                        text(title.clone())
                            .font(k.ty.ui_compact)
                            .color(c.text_base)
                            .truncate()
                            .a11y_hidden(),
                    );
                    if !subtitle.is_empty() {
                        text_col = text_col.child(
                            text(subtitle.clone())
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .truncate()
                                .a11y_hidden(),
                        );
                    }
                    left = left.child(text_col);

                    let badge_text = match source {
                        FileItemSource::Recent => t.palette_recent_badge,
                        FileItemSource::Folder => t.palette_folder_badge,
                    };
                    let badge = row().px(6.0).py(2.0).radius(4.0).fill(badge_bg).child(
                        text(badge_text)
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .a11y_hidden(),
                    );
                    let r = scaled_row_height(row().key(row_key).w_full(), k, 36.0, 4.0)
                        .px(10.0)
                        .py(4.0)
                        .center_y()
                        .justify_between()
                        .gap(10.0)
                        .radius(6.0)
                        .hover(c.hover)
                        .press(c.pressed)
                        .child(left)
                        .child(badge);
                    (format!("{title} ({badge_text})"), r)
                }
                PaletteItem::Command {
                    action,
                    label,
                    group_label,
                } => {
                    let caps = s.shortcuts.keycaps(*action);
                    let left = row()
                        .grow(1.0)
                        .min_w(0.0)
                        .center_y()
                        .gap(8.0)
                        .child(
                            text(group_label.clone())
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .a11y_hidden(),
                        )
                        .child(
                            text(label.clone())
                                .font(k.ty.ui_compact)
                                .color(c.text_base)
                                .truncate()
                                .a11y_hidden(),
                        );
                    let mut r = scaled_row_height(row().key(row_key).w_full(), k, 34.0, 4.0)
                        .px(10.0)
                        .py(4.0)
                        .center_y()
                        .justify_between()
                        .gap(10.0)
                        .radius(6.0)
                        .hover(c.hover)
                        .press(c.pressed)
                        .child(left);
                    if !caps.is_empty() {
                        r = r.child(
                            Keybind::new(&caps)
                                .variant(KeybindVariant::Neutral)
                                .build(k)
                                .a11y_hidden(),
                        );
                    }
                    (format!("{group_label}: {label}"), r)
                }
            };

            let row_el = if is_selected {
                row_el.fill(active_bg)
            } else {
                row_el
            };
            let btn = crate::ui::accessible_option_button(
                row_el,
                a11y_label,
                is_selected,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    execute_palette_item(s, item_clone.clone(), tx);
                },
            );
            list = list.child(btn);
        }
    }

    let scroll_list = col()
        .key("command-palette-list")
        .w_full()
        .max_h(360.0)
        .padding(6.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .scroll_bar(k);

    let mut panel = col()
        .key("command-palette-panel")
        .w_full()
        .fill(c.bg_base)
        .radius(12.0)
        .clip_rounded(12.0)
        .border(1.0, hairline)
        .child(header)
        .child(horizontal_rule(k));

    if mode == CommandPaletteMode::Files && s.folder_tree.is_file_index_loading() {
        panel = panel
            .child(
                row()
                    .key("command-palette-indexing")
                    .w_full()
                    .px(12.0)
                    .py(5.0)
                    .fill(badge_bg)
                    .child(
                        text(t.palette_indexing)
                            .font(k.ty.small)
                            .color(c.text_muted),
                    ),
            )
            .child(horizontal_rule(k));
    } else if mode == CommandPaletteMode::Files && s.folder_tree.is_file_index_truncated() {
        panel = panel
            .child(
                row()
                    .key("command-palette-truncated")
                    .w_full()
                    .px(12.0)
                    .py(5.0)
                    .fill(badge_bg)
                    .child(
                        text(i18n::palette_truncated_notice(lang, MAX_INDEXED_FILES))
                            .font(k.ty.small)
                            .color(c.text_muted),
                    ),
            )
            .child(horizontal_rule(k));
    }

    let footer = row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(
            text(t.palette_hint_tab)
                .font(k.ty.small)
                .color(c.text_faint),
        )
        .child(
            text(t.palette_hint_nav)
                .font(k.ty.small)
                .color(c.text_faint),
        );

    panel = panel
        .child(scroll_list)
        .child(horizontal_rule(k))
        .child(footer);

    Dialog::new("command-palette", t.shortcut_command_palette)
        .open(true)
        .header(false)
        .width(dialog_w)
        .fit()
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.dismiss_command_palette(tx);
        })
        .child(panel)
        .build(k, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{DEFAULT_WINDOW_SIZE, State, Tab};
    use crate::document::{DocumentMode, DocumentOrigin, OpenDocument};
    use crate::folder_tree::{IndexedFile, RecursiveFileIndex};
    use crate::i18n::Language;
    use crate::settings::SettingsDialogState;
    use rune::{App, AppSpec, Env, Key, KeyEvent, Mods};

    fn cmd_chord_event(ch: char, shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Command(ch),
            mods: Mods {
                cmd: true,
                ctrl: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
                shift,
                ..Mods::default()
            },
        }
    }

    fn headless_app_runtime() -> rune::Runtime<State> {
        App::new(AppSpec {
            poll: Some(crate::app::poll_app),
            ..AppSpec::new(
                "mdx-palette-test",
                DEFAULT_WINDOW_SIZE,
                State::default,
                crate::view,
            )
        })
        .on_key_capture(crate::input::handle_key)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::default())
    }

    #[test]
    fn fuzzy_score_ranks_exact_prefix_boundary_and_subsequence() {
        let exact = fuzzy_score("readme", "readme").unwrap();
        let prefix = fuzzy_score("readme", "readme.md").unwrap();
        let boundary = fuzzy_score("rm", "read_me.md").unwrap();
        let scattered = fuzzy_score("rm", "arbitrary_name.md").unwrap();

        assert!(exact > prefix);
        assert!(boundary > scattered);
        assert!(fuzzy_score("README", "readme.md").is_some());
        assert!(fuzzy_score("xyz", "readme.md").is_none());
        assert!(fuzzy_score("设置", "打开设置").is_some());
        assert!(fuzzy_score("导出", "导出 PDF").is_some());
    }

    #[test]
    fn palette_mode_switching_via_gt_prefix_and_tab() {
        let mut p = CommandPaletteState::new(CommandPaletteMode::Files);
        assert_eq!(p.mode(), CommandPaletteMode::Files);
        assert_eq!(p.filter_query(), "");

        p.query.text = ">save".to_owned();
        assert_eq!(p.mode(), CommandPaletteMode::Commands);
        assert_eq!(p.filter_query(), "save");

        p.toggle_mode();
        assert_eq!(p.mode(), CommandPaletteMode::Files);
        assert_eq!(p.query.text, "save");
        assert_eq!(p.query.focus, 4);

        p.toggle_mode();
        assert_eq!(p.mode(), CommandPaletteMode::Commands);
        assert_eq!(p.query.text, ">save");
        assert_eq!(p.query.focus, 5);
    }

    #[test]
    fn palette_filtering_5000_files_completes_under_16ms() {
        let mut s = State::default();
        let root = PathBuf::from("/workspace");
        let files: Vec<IndexedFile> = (0..5_000)
            .map(|i| {
                let rel = format!(
                    "dir_{:02}/sub_{:02}/note_{:04}.md",
                    i / 200,
                    (i / 20) % 10,
                    i
                );
                let name = format!("note_{:04}.md", i);
                IndexedFile {
                    path: root.join(&rel),
                    canonical_path: None,
                    relative_path: rel,
                    file_name: name,
                    is_markdown: true,
                }
            })
            .collect();
        s.folder_tree.root = Some(root.clone());
        s.folder_tree.file_index = Some(RecursiveFileIndex {
            root,
            show_all_files: false,
            scan_gen: s.folder_tree.scan_gen,
            loading: false,
            files,
            truncated: false,
        });

        let start = std::time::Instant::now();
        let results = palette_items(&s, CommandPaletteMode::Files, "sub_03/note_4");
        let elapsed = start.elapsed();

        assert!(!results.is_empty());
        assert!(results.len() <= MAX_VISIBLE_RESULTS);
        assert!(
            elapsed.as_millis() < 16,
            "expected <16ms for 5,000 files, took {:?}",
            elapsed
        );
    }

    #[test]
    fn palette_deduplicates_open_tabs_and_preserves_dirty_edits_on_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let file_a = tmp.path().join("alpha.md");
        let file_b = tmp.path().join("beta.md");
        std::fs::write(&file_a, "# Alpha\n").unwrap();
        std::fs::write(&file_b, "# Beta\n").unwrap();

        let mut s = State::default();
        s.appearance.language = Language::En;
        let mut doc_a = OpenDocument::file("# Alpha\n".to_owned(), file_a.clone());
        doc_a.switch_to_source();
        doc_a.edit.text = "# Alpha edited\n".to_owned();
        doc_a.mark_source_modified();
        assert!(doc_a.is_dirty());

        let doc_b = OpenDocument::file("# Beta\n".to_owned(), file_b.clone());
        s.tabs = vec![Tab::document(1, doc_a), Tab::document(2, doc_b)];
        s.active = 1;
        s.next_tab_id = 3;
        s.recent.push(file_a.clone());
        s.folder_tree.root = Some(tmp.path().to_path_buf());
        s.folder_tree.file_index = Some(RecursiveFileIndex {
            root: tmp.path().to_path_buf(),
            show_all_files: false,
            scan_gen: s.folder_tree.scan_gen,
            loading: false,
            files: vec![
                IndexedFile {
                    path: file_a.clone(),
                    canonical_path: std::fs::canonicalize(&file_a).ok(),
                    relative_path: "alpha.md".to_owned(),
                    file_name: "alpha.md".to_owned(),
                    is_markdown: true,
                },
                IndexedFile {
                    path: file_b.clone(),
                    canonical_path: std::fs::canonicalize(&file_b).ok(),
                    relative_path: "beta.md".to_owned(),
                    file_name: "beta.md".to_owned(),
                    is_markdown: true,
                },
            ],
            truncated: false,
        });

        let items = palette_items(&s, CommandPaletteMode::Files, "alpha");
        assert_eq!(items.len(), 1, "open tab should be deduplicated once");
        assert!(matches!(
            &items[0],
            PaletteItem::OpenTab {
                tab_idx: 0,
                is_dirty: true,
                ..
            }
        ));

        let mut tx = Tx::default();
        execute_palette_item(&mut s, items[0].clone(), &mut tx);
        assert_eq!(s.active, 0);
        assert!(s.active_document().unwrap().is_dirty());
        assert_eq!(s.active_document().unwrap().edit.text, "# Alpha edited\n");
    }

    #[test]
    fn palette_command_mode_filters_document_only_commands_and_dispatches() {
        let mut s = State::default();
        s.appearance.language = Language::En;
        // Empty tab -> no active document
        let empty_cmds = palette_items(&s, CommandPaletteMode::Commands, "");
        let actions: Vec<ShortcutAction> = empty_cmds
            .iter()
            .filter_map(|item| match item {
                PaletteItem::Command { action, .. } => Some(*action),
                _ => None,
            })
            .collect();
        assert!(!actions.contains(&ShortcutAction::Find));
        assert!(!actions.contains(&ShortcutAction::Save));
        assert!(!actions.contains(&ShortcutAction::ExportPdf));
        assert!(!actions.contains(&ShortcutAction::ToggleMode));
        assert!(!actions.contains(&ShortcutAction::ToggleOutline));
        assert!(actions.contains(&ShortcutAction::OpenFile));
        assert!(actions.contains(&ShortcutAction::ToggleSidebar));
        assert!(actions.contains(&ShortcutAction::OpenSettings));

        // With active document -> document commands appear and execute via shared dispatch
        s.tabs = vec![Tab::document(
            1,
            OpenDocument::new("# Hello\n".to_owned(), DocumentOrigin::Untitled),
        )];
        s.active = 0;
        let doc_cmds = palette_items(&s, CommandPaletteMode::Commands, "Preview");
        let toggle = doc_cmds
            .into_iter()
            .find(|item| {
                matches!(
                    item,
                    PaletteItem::Command {
                        action: ShortcutAction::ToggleMode,
                        ..
                    }
                )
            })
            .expect("ToggleMode command should be present");
        let mut tx = Tx::default();
        let initial_mode = s.active_document().unwrap().mode;
        execute_palette_item(&mut s, toggle, &mut tx);
        let expected_mode = match initial_mode {
            DocumentMode::Preview => DocumentMode::Source,
            DocumentMode::Source | DocumentMode::Split => DocumentMode::Preview,
        };
        assert_eq!(s.active_document().unwrap().mode, expected_mode);
        assert!(s.command_palette.is_none());
    }

    #[test]
    fn palette_shortcuts_restore_focus_and_respect_blocking_dialogs() {
        let mut rt = headless_app_runtime();
        rt.update(|s, _| {
            s.appearance.language = Language::En;
            s.tabs = vec![Tab::document(
                1,
                OpenDocument::new("# Doc\n".to_owned(), DocumentOrigin::Untitled),
            )];
            s.active = 0;
        });
        rt.frame(1.0 / 60.0);
        rt.update(|_, tx| {
            tx.focus("settings-button", true);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("settings-button")
        );

        // Open Quick Switcher via mod+p
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(CommandPaletteState::mode),
            Some(CommandPaletteMode::Files)
        );
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("command-palette-input")
        );

        // Escape dismisses and restores focus via overlay_focus_stack
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.command_palette.is_none());
        assert_eq!(
            rt.elements()
                .iter()
                .find(|e| e.focused)
                .and_then(|e| e.key.as_deref()),
            Some("settings-button")
        );

        // Open Command Palette via mod+shift+p
        rt.key(cmd_chord_event('p', true));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(CommandPaletteState::mode),
            Some(CommandPaletteMode::Commands)
        );
        assert_eq!(
            rt.state
                .command_palette
                .as_ref()
                .map(|p| p.query.text.as_str()),
            Some(">")
        );

        // Close and open blocking settings dialog; mod+p must NOT open palette
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.command_palette.is_none(),
            "Escape should dismiss command palette"
        );
        rt.update(|s, _| {
            s.settings = Some(SettingsDialogState::default());
        });
        rt.frame(1.0 / 60.0);
        rt.key(cmd_chord_event('p', false));
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.command_palette.is_none(),
            "mod+p must not open palette while settings dialog is open"
        );
    }
}
