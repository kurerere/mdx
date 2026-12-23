use std::borrow::Cow;
use std::time::Duration;

use crate::app::*;
use crate::document::*;
use crate::find_replace::{WHOLE_WORD_ICON, option_toggle_button};
use crate::folder_tree::{
    FileTreeInlineEditKind, FileTreeInlineEditState, FlatRowKind, SidebarMode,
};
use crate::i18n::{
    Language, error_read_folder, file_delete_confirm_description, file_name_validation_message,
    file_row_label, find_regex_error, folder_row_label, jump_to_heading, recent_folder_label,
    strings, workspace_search_summary, workspace_search_truncated_notice,
};
use crate::templates::StarterTemplate;
use crate::workspace_search::{FlatSearchRowKind, MAX_TOTAL_MATCHES};
use rune::{
    Color, Current, Cursor, Curve, Easing, El, GrowthSpec, Key, Orientation, Phase, ScrollSpec,
    Spring, SpringPair, TextHighlight, TextStyle, Transition, Tx, Vec2, col, el, icon, memo, row,
    text, text_input,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, Menu, MenuItem,
    ScrollBar, glyphs,
};

pub(crate) const OUTLINE_PANEL_WIDTH: f32 = 236.0;
pub(crate) const OUTLINE_MIN_WIDTH: f32 = 160.0;
pub(crate) const OUTLINE_MAX_WIDTH: f32 = 480.0;
pub(crate) const OUTLINE_MIN_CONTENT_WIDTH: f32 = 320.0;
pub(crate) const OUTLINE_DIVIDER_WIDTH: f32 = 1.0;
pub(crate) const OUTLINE_HANDLE_WIDTH: f32 = crate::ui::MIN_TARGET_SIZE;
pub(crate) const OUTLINE_DIVIDER_ACTIVE_WIDTH: f32 = 2.0;
pub(crate) const OUTLINE_KEY_STEP: f32 = 16.0;
pub(crate) const OUTLINE_KEY_STEP_LARGE: f32 = 48.0;
pub(crate) const OUTLINE_DRAWER_SPRING: Spring = Spring::new(0.28, 0.0);
pub(crate) const OUTLINE_MINIMAP_LEFT: f32 = 12.0;
pub(crate) const OUTLINE_MINIMAP_TOP: f32 = 62.0;
pub(crate) const OUTLINE_MINIMAP_CARD_WIDTH: f32 = 248.0;
pub(crate) const OUTLINE_SCROLL_SPY_OFFSET: f32 = 96.0;

pub(crate) fn outline_max_width(body_w: f32) -> f32 {
    (body_w - OUTLINE_DIVIDER_WIDTH - OUTLINE_MIN_CONTENT_WIDTH)
        .clamp(OUTLINE_MIN_WIDTH, OUTLINE_MAX_WIDTH)
}

pub(crate) fn clamp_outline_width(width: f32, body_w: f32) -> f32 {
    let max_w = outline_max_width(body_w);
    width.round().clamp(OUTLINE_MIN_WIDTH, max_w)
}

pub(crate) fn outline_surface_bg(k: &Kit) -> Color {
    use crate::settings::ThemePreset;
    match ThemePreset::from_kit(k) {
        ThemePreset::Dark => rune::oklch(0.215, 0.004, 265.0),
        ThemePreset::Light => rune::oklch(0.985, 0.0, 0.0),
        ThemePreset::Sepia
        | ThemePreset::Nord
        | ThemePreset::SolarizedLight
        | ThemePreset::SolarizedDark => k.c.bg_base,
    }
}

pub(crate) fn minimap_dash_colors(k: &Kit) -> (Color, Color) {
    use crate::settings::ThemePreset;
    let (h1_alpha, sub_alpha) = match ThemePreset::from_kit(k) {
        ThemePreset::Light => (0.64, 0.52),
        ThemePreset::Dark => (0.58, 0.46),
        ThemePreset::Sepia => (0.66, 0.56),
        ThemePreset::Nord => (0.64, 0.52),
        ThemePreset::SolarizedLight => (0.70, 0.60),
        ThemePreset::SolarizedDark => (0.62, 0.50),
    };
    (
        k.alpha(k.c.text_base, h1_alpha),
        k.alpha(k.c.text_base, sub_alpha),
    )
}

fn sidebar_mode_tab(
    key: &'static str,
    label: &'static str,
    selected: bool,
    controls: Option<&str>,
    mode: SidebarMode,
    k: &Kit,
) -> El {
    let c = &k.c;
    let fill = if selected {
        k.alpha(c.text_base, if k.dark { 0.12 } else { 0.08 })
    } else {
        Color::TRANSPARENT
    };
    crate::ui::accessible_tab(
        row()
            .key(key)
            .grow(1.0)
            .min_w(0.0)
            .min_h(k.text_size(26.0).round())
            .px(4.0)
            .py(3.0)
            .center()
            .radius(5.0)
            .fill(fill)
            .hover(c.hover)
            .press(c.pressed)
            .child(
                text(label)
                    .font(if selected {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(if selected { c.text_base } else { c.text_muted })
                    .truncate()
                    .a11y_hidden(),
            ),
        label,
        selected,
        controls,
        true,
        k,
        move |s: &mut State| s.set_sidebar_mode(mode),
    )
}

fn files_panel_body(s: &State, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let dark = k.dark;
    let text_scale_bits = k.text_scale().to_bits();
    let tree = &s.folder_tree;
    let has_root = tree.root.is_some();

    let root_name = tree
        .root
        .as_ref()
        .map(|p| file_name(p))
        .unwrap_or_else(|| t.no_folder_open.to_owned());
    let root_help = tree
        .root
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| t.no_folder_open.to_owned());

    let filter_glyph = if tree.show_all_files {
        &glyphs::EYE
    } else {
        &glyphs::EYE_OFF
    };

    let recent_menu_open = s
        .files_menu
        .is_some_and(|m| m.kind == FilesMenuKind::RecentFolders);
    let template_menu_open = s
        .files_menu
        .is_some_and(|m| m.kind == FilesMenuKind::NewTemplate);
    let switcher_label = if has_root {
        format!("{}: {root_name}", t.switch_folder)
    } else {
        t.switch_folder.to_owned()
    };
    let folder_switcher = crate::ui::accessible_expandable_button(
        row()
            .key("files-folder-switcher")
            .grow(1.0)
            .min_w(0.0)
            .min_h(crate::ui::MIN_TARGET_SIZE)
            .px(4.0)
            .py(2.0)
            .gap(4.0)
            .center_y()
            .radius(5.0)
            .hover(c.hover)
            .press(c.pressed)
            .help(root_help)
            .child(
                text(root_name)
                    .font(k.ty.small_medium)
                    .color(if has_root { c.text_base } else { c.text_faint })
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .child(
                icon(&glyphs::CHEVRON_DOWN, 12.0)
                    .color(c.icon_muted)
                    .a11y_hidden(),
            ),
        switcher_label,
        recent_menu_open,
        true,
        k,
        |s: &mut State, tx: &mut Tx| {
            s.open_files_menu_for_anchor(
                FilesMenuKind::RecentFolders,
                "files-folder-switcher",
                false,
                tx,
            );
        },
    );

    let toolbar = col()
        .key("files-toolbar")
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(2.0)
        .child(
            row()
                .w_full()
                .min_h(k.text_size(26.0).round())
                .gap(4.0)
                .center_y()
                .child(folder_switcher)
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(
                            IconButton::new(filter_glyph)
                                .variant(if tree.show_all_files {
                                    IconButtonVariant::Ghost
                                } else {
                                    IconButtonVariant::GhostMuted
                                })
                                .control_size(ControlSize::Regular)
                                .label(t.show_all_files)
                                .help(t.show_all_files)
                                .on_press(State::toggle_folder_show_all)
                                .build(k)
                                .checked(tree.show_all_files)
                                .key("files-toggle-all"),
                        )
                        .child(
                            IconButton::new(&crate::ui::REFRESH_ICON)
                                .variant(IconButtonVariant::GhostMuted)
                                .control_size(ControlSize::Regular)
                                .label(t.refresh_folder)
                                .help(t.refresh_folder)
                                .disabled(!has_root)
                                .on_press(State::refresh_folder_tree)
                                .build(k)
                                .key("files-refresh"),
                        )
                        .child(
                            IconButton::new(&glyphs::FOLDER_OPEN)
                                .variant(IconButtonVariant::GhostMuted)
                                .control_size(ControlSize::Regular)
                                .label(t.open_folder)
                                .help(t.open_folder)
                                .on_press(request_open_folder)
                                .build(k)
                                .key("files-open-folder"),
                        ),
                ),
        )
        .child(
            row()
                .w_full()
                .min_h(k.text_size(26.0).round())
                .gap(4.0)
                .center_y()
                .child(
                    IconButton::new(&glyphs::PLUS)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Regular)
                        .label(t.new_file_in_folder)
                        .help(t.new_file_in_folder)
                        .disabled(!has_root)
                        .on_press(State::create_file_in_root)
                        .build(k)
                        .key("files-new-file"),
                )
                .child(
                    IconButton::new(&crate::ui::FOLDER_PLUS_ICON)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Regular)
                        .label(t.new_subfolder_in_folder)
                        .help(t.new_subfolder_in_folder)
                        .disabled(!has_root)
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            s.start_inline_create_folder_in_root(tx);
                        })
                        .build(k)
                        .key("files-new-folder"),
                )
                .child(
                    IconButton::new(&crate::ui::TEMPLATE_ICON)
                        .variant(if template_menu_open {
                            IconButtonVariant::Ghost
                        } else {
                            IconButtonVariant::GhostMuted
                        })
                        .control_size(ControlSize::Regular)
                        .label(t.new_from_template)
                        .help(t.new_from_template)
                        .disabled(!has_root)
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            s.open_files_menu_for_anchor(
                                FilesMenuKind::NewTemplate,
                                "files-new-template",
                                false,
                                tx,
                            );
                        })
                        .build(k)
                        .expanded(template_menu_open)
                        .key("files-new-template"),
                ),
        );

    let active_file_path = s
        .active_document()
        .and_then(|d| d.path().map(ToOwned::to_owned));
    let active_file_canon = s
        .active_document()
        .and_then(|d| d.canonical_path().map(ToOwned::to_owned));

    let list = if !has_root {
        col()
            .key("files-no-root")
            .w_full()
            .gap(10.0)
            .padding(14.0)
            .child(crate::ui::status_region(row().w_full().child(
                text(t.no_folder_open).font(k.ty.small).color(c.text_faint),
            )))
            .child(
                Button::new(t.open_folder)
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(request_open_folder)
                    .build(k)
                    .key("files-empty-open-folder"),
            )
    } else if let Some(err) = &tree.status_error {
        let msg = error_read_folder(lang, err);
        col()
            .key("files-root-error")
            .w_full()
            .gap(8.0)
            .padding(12.0)
            .child(crate::ui::status_region(
                row()
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .radius(6.0)
                    .fill(k.c.danger.bg)
                    .child(text(msg).font(k.ty.small).color(k.c.danger.fg)),
            ))
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        Button::new(t.retry_folder)
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(State::refresh_folder_tree)
                            .build(k)
                            .key("files-root-error-retry"),
                    )
                    .child(
                        Button::new(t.open_folder)
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(request_open_folder)
                            .build(k)
                            .key("files-root-error-open-folder"),
                    ),
            )
    } else if tree.is_root_loading() && tree.flat_rows.is_empty() {
        col()
            .key("files-loading")
            .w_full()
            .padding(12.0)
            .child(crate::ui::status_region(row().w_full().px(4.0).child(
                text(t.loading_folder).font(k.ty.small).color(c.text_faint),
            )))
    } else if tree.flat_rows.is_empty() {
        let has_hidden = tree.has_hidden_root_entries();
        let mut empty_col = col()
            .key("files-empty")
            .w_full()
            .gap(10.0)
            .padding(14.0)
            .child(crate::ui::status_region(
                row().w_full().child(
                    text(if has_hidden {
                        t.filtered_empty_folder
                    } else {
                        t.empty_folder
                    })
                    .font(k.ty.small)
                    .color(c.text_faint),
                ),
            ));
        if has_hidden {
            empty_col = empty_col.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(
                        Button::new(t.show_all_files)
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(State::toggle_folder_show_all)
                            .build(k)
                            .key("files-empty-show-all"),
                    )
                    .child(
                        Button::new(t.new_file_in_folder)
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(State::create_file_in_root)
                            .build(k)
                            .key("files-empty-new-file"),
                    ),
            );
        } else {
            empty_col = empty_col.child(
                Button::new(t.new_file_in_folder)
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(State::create_file_in_root)
                    .build(k)
                    .key("files-empty-new-file"),
            );
        }
        empty_col
    } else {
        let panel_kit = k.clone();
        let row_height = k.text_size(28.0).round();
        let tree_rev = tree.tree_rev;
        let show_all = tree.show_all_files;
        let inline_edit_ver = s.file_tree_inline_edit.as_ref().map(|st| {
            (
                st.kind.clone(),
                st.rev,
                st.error,
                st.edit.focused,
                st.edit.text.clone(),
            )
        });
        let ctx_menu_path = s.file_tree_context_menu.as_ref().map(|m| m.path.clone());
        col()
            .key("files-tree-list")
            .role("tree")
            .w_full()
            .gap(1.0)
            .padding(6.0)
            .pb(48.0)
            .growth(GrowthSpec::default())
            .virtual_overscan(0.5, 0.5)
            .virtual_rows_version((
                tree_rev,
                show_all,
                active_file_path,
                active_file_canon,
                inline_edit_ver,
                ctx_menu_path,
                lang,
                dark,
                text_scale_bits,
            ))
            .virtual_rows(
                tree.flat_rows.len(),
                row_height,
                |s: &State, i: usize| -> Cow<'_, str> {
                    if let Some(r) = s.folder_tree.flat_rows.get(i) {
                        Cow::Owned(r.key.clone())
                    } else {
                        Cow::Borrowed("empty-tree-row")
                    }
                },
                move |s: &State, idx: usize| -> El {
                    let Some(item) = s.folder_tree.flat_rows.get(idx) else {
                        return el().key("empty-tree-row");
                    };
                    let c = &panel_kit.c;
                    let t = strings(lang);
                    let indent = 8.0 + (item.depth as f32) * 14.0;
                    let is_ctx_target = s
                        .file_tree_context_menu
                        .as_ref()
                        .is_some_and(|m| m.path == item.path);
                    let ctx_fill = if is_ctx_target {
                        panel_kit.alpha(c.text_base, if dark { 0.12 } else { 0.08 })
                    } else {
                        Color::TRANSPARENT
                    };
                    match &item.kind {
                        FlatRowKind::InlineCreate { is_dir, .. } => {
                            let is_dir = *is_dir;
                            let glyph = if is_dir {
                                &glyphs::FOLDER
                            } else {
                                &glyphs::FILE_TEXT
                            };
                            let label = if is_dir {
                                t.inline_new_folder_label
                            } else {
                                t.inline_new_file_label
                            };
                            let input_el = s
                                .file_tree_inline_edit
                                .as_ref()
                                .map(|st| files_inline_edit_input(st, label, &panel_kit))
                                .unwrap_or_else(el);
                            row()
                                .key(item.key.clone())
                                .w_full()
                                .min_h(row_height)
                                .pl(indent + 18.0)
                                .pr(6.0)
                                .py(1.0)
                                .gap(6.0)
                                .center_y()
                                .child(icon(glyph, 13.0).color(c.icon_muted).a11y_hidden())
                                .child(input_el)
                        }
                        FlatRowKind::Status { message } => crate::ui::status_region(
                            row()
                                .key(item.key.clone())
                                .w_full()
                                .min_h(row_height)
                                .pl(indent + 16.0)
                                .pr(8.0)
                                .py(2.0)
                                .center_y()
                                .child(
                                    text(error_read_folder(lang, message))
                                        .font(panel_kit.ty.small)
                                        .color(c.danger.fg)
                                        .truncate(),
                                ),
                        ),
                        FlatRowKind::Dir {
                            expanded,
                            loading,
                            symlink_cycle,
                        } => {
                            let expanded = *expanded;
                            let loading = *loading;
                            let symlink_cycle = *symlink_cycle;
                            let dir_path = item.path.clone();
                            let row_key = item.key.clone();
                            let chevron = if expanded {
                                &glyphs::CHEVRON_DOWN
                            } else {
                                &glyphs::CHEVRON_RIGHT
                            };
                            let folder_glyph = if expanded {
                                &glyphs::FOLDER_OPEN
                            } else {
                                &glyphs::FOLDER
                            };
                            let is_renaming = s.file_tree_inline_edit.as_ref().is_some_and(|st| {
                                matches!(
                                    &st.kind,
                                    FileTreeInlineEditKind::Rename { path, .. }
                                        if path == &item.path
                                )
                            });
                            if is_renaming && let Some(inline) = s.file_tree_inline_edit.as_ref() {
                                return row()
                                    .key(row_key)
                                    .w_full()
                                    .min_h(row_height)
                                    .pl(indent)
                                    .pr(6.0)
                                    .py(1.0)
                                    .gap(6.0)
                                    .center_y()
                                    .child(icon(chevron, 12.0).color(c.icon_muted).a11y_hidden())
                                    .child(
                                        icon(folder_glyph, 14.0).color(c.icon_muted).a11y_hidden(),
                                    )
                                    .child(files_inline_edit_input(
                                        inline,
                                        t.inline_rename_label,
                                        &panel_kit,
                                    ));
                            }
                            let label = if symlink_cycle {
                                format!("{} ({})", item.name, t.symlink_loop_skipped)
                            } else {
                                folder_row_label(lang, &item.name, expanded)
                            };
                            let mut row_el = row()
                                .key(row_key.clone())
                                .w_full()
                                .min_h(row_height)
                                .pl(indent)
                                .pr(8.0)
                                .py(2.0)
                                .gap(6.0)
                                .center_y()
                                .radius(5.0)
                                .fill(ctx_fill)
                                .hover(c.hover)
                                .press(c.pressed)
                                .child(
                                    icon(chevron, 12.0)
                                        .color(if symlink_cycle {
                                            c.text_faint
                                        } else {
                                            c.icon_muted
                                        })
                                        .a11y_hidden(),
                                )
                                .child(
                                    icon(folder_glyph, 14.0)
                                        .color(if symlink_cycle {
                                            c.text_faint
                                        } else {
                                            c.icon_muted
                                        })
                                        .a11y_hidden(),
                                )
                                .child(
                                    text(item.name.clone())
                                        .font(panel_kit.ty.ui_compact)
                                        .color(if symlink_cycle {
                                            c.text_faint
                                        } else {
                                            c.text_base
                                        })
                                        .truncate()
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .a11y_hidden(),
                                );
                            if loading {
                                row_el = row_el.child(
                                    text("…")
                                        .font(panel_kit.ty.small)
                                        .color(c.text_faint)
                                        .a11y_hidden(),
                                );
                            }
                            let dir_path_press = dir_path.clone();
                            let dir_path_sec = dir_path.clone();
                            let row_key_sec = row_key.clone();
                            let dir_path_key = dir_path;
                            let row_key_key = row_key;
                            crate::ui::accessible_tree_row(
                                row_el,
                                label,
                                crate::ui::TreeRowA11y {
                                    depth: item.depth,
                                    expanded: Some(expanded),
                                    loading,
                                    selected: false,
                                    enabled: !symlink_cycle,
                                },
                                &panel_kit,
                                move |s: &mut State| s.toggle_folder_expand(&dir_path_press),
                            )
                            .on_secondary_press(move |s: &mut State, press, _| {
                                s.open_file_tree_context_menu_at(
                                    dir_path_sec.clone(),
                                    true,
                                    symlink_cycle,
                                    row_key_sec.clone(),
                                    press.x,
                                    press.y,
                                );
                            })
                            .on_key(move |s: &mut State, ev, tx| {
                                let no_cmd_mods =
                                    !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.logo;
                                if ev.key == Key::Function(10) && ev.mods.shift && no_cmd_mods {
                                    s.open_file_tree_context_menu_for_anchor(
                                        dir_path_key.clone(),
                                        true,
                                        symlink_cycle,
                                        row_key_key.clone(),
                                        true,
                                        tx,
                                    );
                                    return true;
                                }
                                if !symlink_cycle && no_cmd_mods && !ev.mods.shift {
                                    if ev.key == Key::Function(2) {
                                        s.start_inline_rename(
                                            dir_path_key.clone(),
                                            true,
                                            row_key_key.clone(),
                                            tx,
                                        );
                                        return true;
                                    }
                                    if matches!(ev.key, Key::Delete | Key::Backspace) {
                                        s.request_delete_entry(
                                            dir_path_key.clone(),
                                            true,
                                            row_key_key.clone(),
                                            true,
                                        );
                                        return true;
                                    }
                                }
                                false
                            })
                        }
                        FlatRowKind::File { is_markdown } => {
                            let is_markdown = *is_markdown;
                            let file_path = item.path.clone();
                            let row_key = item.key.clone();
                            let is_renaming = s.file_tree_inline_edit.as_ref().is_some_and(|st| {
                                matches!(
                                    &st.kind,
                                    FileTreeInlineEditKind::Rename { path, .. }
                                        if path == &item.path
                                )
                            });
                            let file_glyph = if is_markdown {
                                &glyphs::FILE_TEXT
                            } else {
                                &glyphs::FILE
                            };
                            if is_renaming && let Some(inline) = s.file_tree_inline_edit.as_ref() {
                                return row()
                                    .key(row_key)
                                    .w_full()
                                    .min_h(row_height)
                                    .pl(indent + 18.0)
                                    .pr(6.0)
                                    .py(1.0)
                                    .gap(6.0)
                                    .center_y()
                                    .child(icon(file_glyph, 13.0).color(c.icon_muted).a11y_hidden())
                                    .child(files_inline_edit_input(
                                        inline,
                                        t.inline_rename_label,
                                        &panel_kit,
                                    ));
                            }
                            let is_active = s.active_document().is_some_and(|doc| {
                                doc.path().is_some_and(|p| {
                                    crate::windows::cached_paths_match(
                                        p,
                                        doc.canonical_path(),
                                        &item.path,
                                        item.canonical_path.as_deref(),
                                    )
                                })
                            });
                            let active_fill = if is_ctx_target {
                                ctx_fill
                            } else if is_active {
                                panel_kit.alpha(c.text_base, if dark { 0.10 } else { 0.06 })
                            } else {
                                Color::TRANSPARENT
                            };
                            let label = file_row_label(lang, &item.name);
                            let file_path_press = file_path.clone();
                            let file_path_sec = file_path.clone();
                            let row_key_sec = row_key.clone();
                            let file_path_key = file_path;
                            let row_key_key = row_key;
                            crate::ui::accessible_tree_row(
                                row()
                                    .key(row_key_sec.clone())
                                    .w_full()
                                    .min_h(row_height)
                                    .pl(indent + 18.0)
                                    .pr(8.0)
                                    .py(2.0)
                                    .gap(6.0)
                                    .center_y()
                                    .radius(5.0)
                                    .fill(active_fill)
                                    .hover(c.hover)
                                    .press(c.pressed)
                                    .child(
                                        icon(file_glyph, 13.0)
                                            .color(if is_active {
                                                c.text_base
                                            } else {
                                                c.icon_muted
                                            })
                                            .a11y_hidden(),
                                    )
                                    .child(
                                        text(item.name.clone())
                                            .font(if is_active {
                                                panel_kit.ty.ui_medium
                                            } else {
                                                panel_kit.ty.ui_compact
                                            })
                                            .color(if is_active {
                                                c.text_base
                                            } else if is_markdown {
                                                c.text_muted
                                            } else {
                                                c.text_faint
                                            })
                                            .truncate()
                                            .grow(1.0)
                                            .min_w(0.0)
                                            .a11y_hidden(),
                                    ),
                                label,
                                crate::ui::TreeRowA11y {
                                    depth: item.depth,
                                    expanded: None,
                                    loading: false,
                                    selected: is_active,
                                    enabled: true,
                                },
                                &panel_kit,
                                move |s: &mut State| load_file(s, &file_path_press),
                            )
                            .on_secondary_press(move |s: &mut State, press, _| {
                                s.open_file_tree_context_menu_at(
                                    file_path_sec.clone(),
                                    false,
                                    false,
                                    row_key_sec.clone(),
                                    press.x,
                                    press.y,
                                );
                            })
                            .on_key(move |s: &mut State, ev, tx| {
                                let no_cmd_mods =
                                    !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.logo;
                                if ev.key == Key::Function(10) && ev.mods.shift && no_cmd_mods {
                                    s.open_file_tree_context_menu_for_anchor(
                                        file_path_key.clone(),
                                        false,
                                        false,
                                        row_key_key.clone(),
                                        true,
                                        tx,
                                    );
                                    return true;
                                }
                                if no_cmd_mods && !ev.mods.shift {
                                    if ev.key == Key::Function(2) {
                                        s.start_inline_rename(
                                            file_path_key.clone(),
                                            false,
                                            row_key_key.clone(),
                                            tx,
                                        );
                                        return true;
                                    }
                                    if matches!(ev.key, Key::Delete | Key::Backspace) {
                                        s.request_delete_entry(
                                            file_path_key.clone(),
                                            false,
                                            row_key_key.clone(),
                                            true,
                                        );
                                        return true;
                                    }
                                }
                                false
                            })
                        }
                    }
                },
            )
    };

    let inline_error_banner = s
        .file_tree_inline_edit
        .as_ref()
        .and_then(|st| st.error)
        .map(|err| {
            crate::ui::alert_banner(
                row()
                    .key("files-inline-error")
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .fill(k.c.danger.bg)
                    .child(
                        text(file_name_validation_message(lang, err))
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                            .wrap()
                            .w_full(),
                    ),
            )
        });

    let mut panel = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(toolbar)
        .child(crate::ui::horizontal_rule(k));
    if let Some(err_bar) = inline_error_banner {
        panel = panel.child(err_bar).child(crate::ui::horizontal_rule(k));
    }
    panel.child(
        col()
            .key("files-scroll")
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

fn files_inline_edit_input(inline: &FileTreeInlineEditState, label: &'static str, k: &Kit) -> El {
    let c = &k.c;
    let hairline = crate::ui::control_border(k);
    let border_color = if inline.error.is_some() {
        c.danger.fg
    } else {
        crate::ui::focus_border_color(inline.edit.focused, hairline, k)
    };
    let bg = k.alpha(c.text_base, if k.dark { 0.08 } else { 0.05 });
    text_input(&inline.edit, k.ty.ui_compact)
        .single_line()
        .key("files-inline-edit")
        .label(label)
        .grow(1.0)
        .min_w(0.0)
        .min_h(k.text_size(24.0).round())
        .px(6.0)
        .py(2.0)
        .radius(4.0)
        .fill(bg)
        .border(1.0, border_color)
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .on_edit(|s: &mut State| {
            &mut s
                .file_tree_inline_edit
                .as_mut()
                .expect("files inline edit active")
                .edit
        })
        .on_focus_change(|s: &mut State, focused, tx| {
            let should_commit = if let Some(st) = &mut s.file_tree_inline_edit {
                st.edit.focused = focused;
                st.rev = st.rev.wrapping_add(1);
                if focused {
                    st.has_focused = true;
                    false
                } else {
                    st.has_focused
                }
            } else {
                false
            };
            if should_commit {
                s.commit_file_tree_inline_edit(tx);
            }
        })
        .on_input_change(|s: &mut State, _| {
            if let Some(st) = &mut s.file_tree_inline_edit {
                st.error = None;
                st.rev = st.rev.wrapping_add(1);
            }
        })
        .on_input_key(|s: &mut State, ev, tx| {
            let no_mods =
                !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift && !ev.mods.logo;
            if ev.key == Key::Enter && no_mods {
                s.commit_file_tree_inline_edit(tx);
                return true;
            }
            if ev.key == Key::Escape && no_mods {
                s.cancel_file_tree_inline_edit(tx);
                return true;
            }
            false
        })
}

pub(crate) fn file_tree_context_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(menu) = &s.file_tree_context_menu else {
        return;
    };
    let t = strings(s.appearance.language);
    let path = menu.path.clone();
    let is_dir = menu.is_dir;
    let symlink_cycle = menu.symlink_cycle;
    let row_key = menu.row_key.clone();

    let mut builder = Menu::new("file-tree-context")
        .label(t.file_tree_context_menu)
        .at(menu.x, menu.y)
        .min_width(204.0)
        .open(true)
        .modal_secondary_repost(true)
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.dismiss_file_tree_context_menu(tx);
        });

    if is_dir {
        let p_file = path.clone();
        let rk_file = row_key.clone();
        let p_dir = path.clone();
        let rk_dir = row_key.clone();
        builder = builder
            .item(
                MenuItem::new(t.ctx_new_file)
                    .key("file-ctx-new-file")
                    .disabled(symlink_cycle)
                    .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                        s.start_inline_create_file(p_file.clone(), rk_file.clone(), tx);
                    }),
            )
            .item(
                MenuItem::new(t.ctx_new_subfolder)
                    .key("file-ctx-new-folder")
                    .disabled(symlink_cycle)
                    .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                        s.start_inline_create_folder(p_dir.clone(), rk_dir.clone(), tx);
                    }),
            )
            .separator();
    }

    let p_rename = path.clone();
    let rk_rename = row_key.clone();
    let p_dup = path.clone();
    let p_copy = path.clone();
    let rk_copy = row_key.clone();
    let p_reveal = path.clone();
    let p_delete = path;
    let rk_delete = row_key;

    let _ = builder
        .item(
            MenuItem::new(t.ctx_rename)
                .key("file-ctx-rename")
                .disabled(symlink_cycle)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    s.start_inline_rename(p_rename.clone(), is_dir, rk_rename.clone(), tx);
                }),
        )
        .item(
            MenuItem::new(t.ctx_duplicate)
                .key("file-ctx-duplicate")
                .disabled(symlink_cycle)
                .on_select(move |s: &mut State| {
                    s.request_duplicate_entry(p_dup.clone());
                }),
        )
        .separator()
        .item(
            MenuItem::new(t.ctx_copy_path)
                .key("file-ctx-copy-path")
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    s.copy_entry_path(&p_copy, &rk_copy, tx);
                }),
        )
        .item(
            MenuItem::new(t.ctx_reveal_in_file_manager)
                .key("file-ctx-reveal")
                .on_select(move |s: &mut State| {
                    s.request_reveal_entry(p_reveal.clone());
                }),
        )
        .separator()
        .item(
            MenuItem::new(t.ctx_move_to_trash)
                .key("file-ctx-delete")
                .disabled(symlink_cycle)
                .on_select(move |s: &mut State| {
                    s.request_delete_entry(p_delete.clone(), is_dir, rk_delete.clone(), false);
                }),
        )
        .build(k, overlays);
}

pub(crate) fn file_delete_confirm_dialog(
    s: &State,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
) {
    let Some(confirm) = &s.file_delete_confirm else {
        return;
    };
    let lang = s.appearance.language;
    let t = strings(lang);
    let name = file_name(&confirm.path);
    let title = if confirm.permanent_fallback {
        t.file_delete_permanent_title
    } else {
        t.file_delete_confirm_title
    };
    let accept_label = if confirm.permanent_fallback {
        t.file_delete_permanently
    } else {
        t.file_delete_move_to_trash
    };
    let desc = file_delete_confirm_description(
        lang,
        &name,
        confirm.is_dir,
        confirm.permanent_fallback,
        &confirm.dirty_tab_names,
        confirm.fallback_reason.as_deref(),
    );
    let footer = row()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(t.unsaved_cancel)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.dismiss_file_delete_confirm(tx);
                })
                .build(k)
                .key("file-delete-confirm-cancel"),
        )
        .child(
            Button::new(accept_label)
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.confirm_delete_entry(tx);
                })
                .build(k)
                .key("file-delete-confirm-accept"),
        );

    Dialog::new("file-delete-confirm", title)
        .open(true)
        .width(crate::ui::scaled_dialog_width(k, 420.0, viewport))
        .fit()
        .description(desc)
        .close_label(t.unsaved_cancel)
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.dismiss_file_delete_confirm(tx);
        })
        .footer(footer)
        .build(k, overlays);
}

fn search_panel_body(s: &State, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let dark = k.dark;
    let text_scale_bits = k.text_scale().to_bits();
    let has_root = s.folder_tree.root.is_some();

    if !has_root {
        return col()
            .key("search-no-root")
            .w_full()
            .grow(1.0)
            .gap(10.0)
            .padding(14.0)
            .child(crate::ui::status_region(row().w_full().child(
                text(t.no_folder_open).font(k.ty.small).color(c.text_faint),
            )))
            .child(
                Button::new(t.open_folder)
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(request_open_folder)
                    .build(k)
                    .key("search-empty-open-folder"),
            );
    }

    let ws = &s.workspace_search;
    let hairline = crate::ui::control_border(k);
    let input_bg = k.alpha(c.text_base, if dark { 0.08 } else { 0.04 });
    let input_border = if ws.regex_error.is_some() {
        c.danger.fg
    } else if ws.query.focused {
        c.border_focus
    } else {
        hairline
    };

    let search_input = text_input(&ws.query, k.ty.ui_compact)
        .single_line()
        .key("workspace-search-input")
        .label(t.search_in_folder_placeholder)
        .grow(1.0)
        .min_w(0.0)
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .placeholder(t.search_in_folder_placeholder, c.text_faint)
        .on_edit(|s: &mut State| &mut s.workspace_search.query)
        .on_focus_change(|s: &mut State, focused, _| {
            s.workspace_search.query.focused = focused;
        })
        .on_input_change(|s: &mut State, tx| {
            s.schedule_workspace_search(tx);
        })
        .on_input_key(|s: &mut State, ev, _tx| {
            if ev.key == Key::Enter && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt {
                s.dispatch_workspace_search_now();
                return true;
            }
            false
        });

    let mut input_shell = row()
        .w_full()
        .min_h(k.text_size(28.0).round())
        .pl(8.0)
        .pr(4.0)
        .py(2.0)
        .gap(4.0)
        .center_y()
        .radius(6.0)
        .fill(input_bg)
        .border(1.0, input_border)
        .child(search_input);

    if !ws.query.text.is_empty() {
        input_shell = input_shell.child(
            IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .label(t.search_clear)
                .help(t.search_clear)
                .on_press(State::clear_workspace_search_query)
                .build(k)
                .key("workspace-search-clear"),
        );
    }

    let case_btn = option_toggle_button(
        "workspace-search-case-toggle",
        t.match_case,
        ws.case_sensitive,
        text("Aa")
            .font(k.text(TextStyle::new(11.0, 600.0).lh(13.0)))
            .color(if ws.case_sensitive {
                c.text_base
            } else {
                c.text_muted
            })
            .a11y_hidden(),
        k,
        |s, _| s.toggle_workspace_search_case(),
    );

    let word_btn = option_toggle_button(
        "workspace-search-word-toggle",
        t.whole_word,
        ws.whole_word,
        icon(&WHOLE_WORD_ICON, k.text_size(14.0).min(18.0))
            .color(if ws.whole_word {
                c.text_base
            } else {
                c.text_muted
            })
            .a11y_hidden(),
        k,
        |s, _| s.toggle_workspace_search_whole_word(),
    );

    let regex_btn = option_toggle_button(
        "workspace-search-regex-toggle",
        t.use_regex,
        ws.use_regex,
        text(".*")
            .font(k.text(TextStyle::new(11.0, 600.0).lh(13.0)))
            .color(if ws.use_regex {
                c.text_base
            } else {
                c.text_muted
            })
            .a11y_hidden(),
        k,
        |s, _| s.toggle_workspace_search_regex(),
    );

    let options_row = row()
        .key("workspace-search-options")
        .w_full()
        .gap(4.0)
        .center_y()
        .child(case_btn)
        .child(word_btn)
        .child(regex_btn);

    let mut header = col()
        .key("workspace-search-header")
        .w_full()
        .px(8.0)
        .py(8.0)
        .gap(6.0)
        .child(input_shell)
        .child(options_row);

    if let Some(err) = ws.regex_error.as_ref() {
        let err_msg = find_regex_error(lang, err);
        let err_border = k.alpha(c.danger.icon, if dark { 0.35 } else { 0.25 });
        header = header.child(crate::ui::alert_banner(
            row()
                .key("workspace-search-regex-error")
                .label(err_msg.clone())
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(5.0)
                .radius(6.0)
                .fill(c.danger.bg)
                .border(1.0, err_border)
                .child(
                    text(err_msg)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.danger.fg)
                        .wrap(),
                ),
        ));
    } else if !ws.query.text.is_empty() && (!ws.groups.is_empty() || ws.scanning) {
        let summary =
            workspace_search_summary(lang, ws.total_matches, ws.total_files_matched, ws.scanning);
        header = header.child(crate::ui::status_region(
            row()
                .key("workspace-search-summary")
                .w_full()
                .px(2.0)
                .child(
                    text(summary)
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        ));
    }

    if ws.truncated {
        let notice = workspace_search_truncated_notice(lang, MAX_TOTAL_MATCHES);
        let warn_bg = k.alpha(c.text_base, if dark { 0.08 } else { 0.05 });
        header = header.child(crate::ui::status_region(
            row()
                .key("workspace-search-truncated")
                .w_full()
                .px(8.0)
                .py(4.0)
                .radius(5.0)
                .fill(warn_bg)
                .child(
                    text(notice)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        ));
    }

    let list = if ws.query.text.is_empty() {
        col()
            .key("search-empty-prompt")
            .w_full()
            .padding(12.0)
            .child(
                text(t.search_prompt)
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .wrap(),
            )
    } else if ws.regex_error.is_some() {
        col().key("search-regex-error-empty").w_full()
    } else if ws.flat_rows.is_empty() && ws.scanning {
        col()
            .key("search-scanning")
            .w_full()
            .padding(12.0)
            .child(crate::ui::status_region(row().w_full().px(4.0).child(
                text(t.search_scanning).font(k.ty.small).color(c.text_faint),
            )))
    } else if ws.flat_rows.is_empty() {
        col()
            .key("search-no-results")
            .w_full()
            .padding(12.0)
            .child(crate::ui::status_region(
                row().w_full().px(4.0).child(
                    text(t.search_no_results)
                        .font(k.ty.small)
                        .color(c.text_faint),
                ),
            ))
    } else {
        let panel_kit = k.clone();
        let row_height = k.text_size(28.0).round();
        let results_rev = ws.results_rev;
        let scanning = ws.scanning;
        col()
            .key("search-results-list")
            .role("tree")
            .w_full()
            .gap(1.0)
            .padding(6.0)
            .pb(48.0)
            .growth(GrowthSpec::default())
            .virtual_overscan(0.5, 0.5)
            .virtual_rows_version((results_rev, scanning, lang, dark, text_scale_bits))
            .virtual_rows(
                ws.flat_rows.len(),
                row_height,
                |s: &State, i: usize| -> Cow<'_, str> {
                    if let Some(r) = s.workspace_search.flat_rows.get(i) {
                        Cow::Owned(r.key.clone())
                    } else {
                        Cow::Borrowed("empty-search-row")
                    }
                },
                move |s: &State, idx: usize| -> El {
                    let Some(item) = s.workspace_search.flat_rows.get(idx) else {
                        return el().key("empty-search-row");
                    };
                    let c = &panel_kit.c;
                    match item.kind {
                        FlatSearchRowKind::FileHeader { group_idx } => {
                            let Some(group) = s.workspace_search.groups.get(group_idx) else {
                                return el().key("empty-search-row");
                            };
                            let collapsed = s.workspace_search.is_file_collapsed(&group.path);
                            let expanded = !collapsed;
                            let file_path = group.path.clone();
                            let chevron = if expanded {
                                &glyphs::CHEVRON_DOWN
                            } else {
                                &glyphs::CHEVRON_RIGHT
                            };
                            let badge_bg =
                                panel_kit.alpha(c.text_base, if dark { 0.12 } else { 0.08 });
                            let badge_text = group.matches.len().to_string();
                            let label = format!("{} ({})", group.display_path, badge_text);
                            crate::ui::accessible_tree_row(
                                row()
                                    .key(item.key.clone())
                                    .w_full()
                                    .min_h(row_height)
                                    .px(6.0)
                                    .py(2.0)
                                    .gap(6.0)
                                    .center_y()
                                    .radius(5.0)
                                    .hover(c.hover)
                                    .press(c.pressed)
                                    .child(icon(chevron, 12.0).color(c.icon_muted).a11y_hidden())
                                    .child(
                                        icon(&glyphs::FILE_TEXT, 13.0)
                                            .color(c.icon_muted)
                                            .a11y_hidden(),
                                    )
                                    .child(
                                        text(group.display_path.clone())
                                            .font(panel_kit.ty.ui_medium)
                                            .color(c.text_base)
                                            .truncate()
                                            .grow(1.0)
                                            .min_w(0.0)
                                            .a11y_hidden(),
                                    )
                                    .child(
                                        row()
                                            .px(6.0)
                                            .py(1.0)
                                            .radius(10.0)
                                            .fill(badge_bg)
                                            .center()
                                            .child(
                                                text(badge_text)
                                                    .font(panel_kit.ty.small)
                                                    .color(c.text_muted)
                                                    .a11y_hidden(),
                                            ),
                                    ),
                                label,
                                crate::ui::TreeRowA11y {
                                    depth: 0,
                                    expanded: Some(expanded),
                                    loading: false,
                                    selected: false,
                                    enabled: true,
                                },
                                &panel_kit,
                                move |s: &mut State| s.toggle_workspace_search_file(&file_path),
                            )
                        }
                        FlatSearchRowKind::Match {
                            group_idx,
                            match_idx,
                        } => {
                            let Some(group) = s.workspace_search.groups.get(group_idx) else {
                                return el().key("empty-search-row");
                            };
                            let Some(m) = group.matches.get(match_idx) else {
                                return el().key("empty-search-row");
                            };
                            let match_bg =
                                rune::oklch(0.84, 0.14, 85.0).alpha(if dark { 0.34 } else { 0.40 });
                            let mut snippet_el = text(m.snippet.clone())
                                .font(panel_kit.ty.small)
                                .color(c.text_muted)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0)
                                .a11y_hidden();
                            let r = &m.snippet_match_range;
                            if r.start < r.end
                                && r.end <= m.snippet.len()
                                && m.snippet.is_char_boundary(r.start)
                                && m.snippet.is_char_boundary(r.end)
                            {
                                snippet_el = snippet_el.text_highlights(vec![
                                    TextHighlight::new(r.clone(), match_bg).pad(1.0).radius(2.0),
                                ]);
                            }
                            let line_str = m.line_number.to_string();
                            let label =
                                format!("{}:{} {}", group.display_path, m.line_number, m.snippet);
                            crate::ui::accessible_option_button(
                                row()
                                    .key(item.key.clone())
                                    .w_full()
                                    .min_h(row_height)
                                    .pl(22.0)
                                    .pr(8.0)
                                    .py(2.0)
                                    .gap(6.0)
                                    .center_y()
                                    .radius(5.0)
                                    .hover(c.hover)
                                    .press(c.pressed)
                                    .child(
                                        text(line_str)
                                            .font(panel_kit.ty.small)
                                            .color(c.text_faint)
                                            .min_w(22.0)
                                            .a11y_hidden(),
                                    )
                                    .child(snippet_el),
                                label,
                                false,
                                true,
                                &panel_kit,
                                move |s: &mut State, tx: &mut Tx| {
                                    s.open_workspace_search_match(group_idx, match_idx, tx);
                                },
                            )
                        }
                    }
                },
            )
    };

    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header)
        .child(crate::ui::horizontal_rule(k))
        .child(
            col()
                .key("search-scroll")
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

fn backlinks_panel_body(s: &State, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let index = &s.folder_tree.link_index;
    let active_doc = s.active_document();
    let active_path = active_doc.and_then(OpenDocument::path);
    let active_canonical = active_doc.and_then(OpenDocument::canonical_path);
    let has_target = s.folder_tree.root.is_some() && active_path.is_some();
    let entries = if has_target {
        index.backlinks_for(active_path, active_canonical)
    } else {
        &[]
    };

    let header_title = active_path
        .map(file_name)
        .unwrap_or_else(|| t.backlinks.to_owned());
    let mut toolbar = row()
        .key("backlinks-toolbar")
        .w_full()
        .min_h(k.text_size(34.0).round())
        .px(10.0)
        .py(4.0)
        .gap(6.0)
        .center_y()
        .child(
            text(header_title)
                .font(k.ty.small_medium)
                .color(if has_target {
                    c.text_base
                } else {
                    c.text_faint
                })
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if has_target && !entries.is_empty() {
        toolbar = toolbar.child(
            text(entries.len().to_string())
                .key("backlinks-count")
                .font(k.ty.small)
                .color(c.text_faint),
        );
    }
    if s.folder_tree.root.is_some() {
        toolbar = toolbar.child(
            IconButton::new(&crate::ui::REFRESH_ICON)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .label(t.refresh_folder)
                .help(t.refresh_folder)
                .on_press(State::enqueue_link_index_full_scan)
                .build(k)
                .key("backlinks-refresh"),
        );
    }

    let mut list = col().w_full().gap(4.0).padding(8.0).pb(48.0);
    if !has_target {
        list = list.child(
            row()
                .key("backlinks-empty-folder")
                .w_full()
                .px(8.0)
                .py(6.0)
                .child(
                    text(t.backlinks_open_folder_hint)
                        .font(k.ty.small)
                        .color(c.text_faint),
                ),
        );
    } else if index.loading && !index.loaded {
        list = list.child(
            row()
                .key("backlinks-loading")
                .w_full()
                .px(8.0)
                .py(6.0)
                .child(
                    text(t.backlinks_loading)
                        .font(k.ty.small)
                        .color(c.text_faint),
                ),
        );
    } else if entries.is_empty() {
        list = list.child(
            row()
                .key("backlinks-empty")
                .w_full()
                .px(8.0)
                .py(6.0)
                .child(text(t.no_backlinks).font(k.ty.small).color(c.text_faint)),
        );
    } else {
        for (idx, entry) in entries.iter().enumerate() {
            let source_path = entry.source_path.clone();
            let byte_offset = entry.byte_offset;
            let meta = if entry.source_relative != entry.source_name {
                format!("{} · L{}", entry.source_relative, entry.line_number)
            } else {
                format!("L{}", entry.line_number)
            };
            let a11y_label = format!(
                "{} (L{}): {}",
                entry.source_name, entry.line_number, entry.snippet
            );
            let card = col()
                .key(format!("backlink-row-{idx}"))
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(2.0)
                .radius(6.0)
                .hover(c.hover)
                .press(c.pressed)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .a11y_hidden()
                        .child(icon(&glyphs::FILE_TEXT, 12.0).color(c.icon_muted))
                        .child(
                            text(entry.source_name.clone())
                                .font(k.ty.ui_medium)
                                .color(c.text_base)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(text(meta).font(k.ty.small).color(c.text_faint).truncate()),
                )
                .child(
                    text(entry.snippet.clone())
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate()
                        .a11y_hidden(),
                );
            let item = crate::ui::accessible_option_button(
                card,
                a11y_label,
                false,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    load_file(s, &source_path);
                    if let Some(doc) = s.active_document_mut() {
                        doc.jump_to_backlink_offset(byte_offset, tx);
                    }
                },
            );
            list = list.child(item);
        }
    }

    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(toolbar)
        .child(crate::ui::horizontal_rule(k))
        .child(
            col()
                .key("backlinks-scroll")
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

pub(crate) fn outline_panel(s: &State, width: f32, body_w: f32, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let dark = k.dark;
    let text_scale_bits = k.text_scale().to_bits();
    let mode = s.sidebar_mode;

    let mode_switcher = row()
        .key("sidebar-mode-switcher")
        .role("tablist")
        .orientation(Orientation::Horizontal)
        .w_full()
        .gap(2.0)
        .padding(2.0)
        .radius(7.0)
        .fill(k.alpha(c.text_base, if dark { 0.06 } else { 0.04 }))
        .center_y()
        .child(sidebar_mode_tab(
            "sidebar-tab-files",
            t.files,
            mode == SidebarMode::Files,
            Some("files-scroll"),
            SidebarMode::Files,
            k,
        ))
        .child(sidebar_mode_tab(
            "sidebar-tab-outline",
            t.outline,
            mode == SidebarMode::Outline,
            Some("outline-scroll"),
            SidebarMode::Outline,
            k,
        ))
        .child(sidebar_mode_tab(
            "sidebar-tab-search",
            t.search,
            mode == SidebarMode::Search,
            Some("search-scroll"),
            SidebarMode::Search,
            k,
        ))
        .child(sidebar_mode_tab(
            "sidebar-tab-backlinks",
            t.backlinks,
            mode == SidebarMode::Backlinks,
            Some("backlinks-scroll"),
            SidebarMode::Backlinks,
            k,
        ));

    let body = match mode {
        SidebarMode::Files => files_panel_body(s, lang, k),
        SidebarMode::Search => search_panel_body(s, lang, k),
        SidebarMode::Backlinks => backlinks_panel_body(s, lang, k),
        SidebarMode::Outline => {
            let tab_id = s.active_tab().id;
            let list = match s.active_document() {
                Some(doc) if !doc.cached_headings.is_empty() => {
                    let headings = &doc.cached_headings;
                    let structure_rev = doc.structure_rev;
                    let panel_kit = k.clone();
                    let row_height = k.text_size(30.0).round();
                    col()
                        .key(format!("outline-list-{tab_id}"))
                        .w_full()
                        .gap(2.0)
                        .padding(8.0)
                        .pb(48.0)
                        .growth(GrowthSpec::default())
                        .virtual_overscan(0.5, 0.5)
                        .virtual_rows_version((tab_id, structure_rev, lang, dark, text_scale_bits))
                        .virtual_rows(
                            headings.len(),
                            row_height,
                            |s: &State, i: usize| -> Cow<'_, str> {
                                let Some(doc) = s.active_document() else {
                                    return Cow::Borrowed("empty-outline-row");
                                };
                                if let Some(h) = doc.cached_headings.get(i) {
                                    Cow::Owned(format!("outline-row-{}", h.key))
                                } else {
                                    Cow::Borrowed("empty-outline-row")
                                }
                            },
                            move |s: &State, idx: usize| -> El {
                                let Some(doc) = s.active_document() else {
                                    return el().key("empty-outline-row");
                                };
                                let Some(h) = doc.cached_headings.get(idx) else {
                                    return el().key("empty-outline-row");
                                };
                                let doc_tab_id = s.active_tab().id;
                                let is_active = doc.active_heading_key() == Some(h.key.as_str());
                                let row_key = format!("outline-row-{}", h.key);
                                memo(
                                    row_key,
                                    (
                                        doc_tab_id,
                                        doc.structure_rev,
                                        is_active,
                                        lang,
                                        dark,
                                        text_scale_bits,
                                    ),
                                    || {
                                        #[cfg(test)]
                                        OUTLINE_PANEL_ROWS_REBUILDS
                                            .with(|count| count.set(count.get() + 1));
                                        let c = &panel_kit.c;
                                        let key_for_state = h.key.clone();
                                        let key = h.key.clone();
                                        let label = jump_to_heading(lang, &h.text);
                                        let indent =
                                            10.0 + (h.level.saturating_sub(1) as f32) * 14.0;
                                        let active_fill = if is_active {
                                            panel_kit
                                                .alpha(c.text_base, if dark { 0.10 } else { 0.06 })
                                        } else {
                                            Color::TRANSPARENT
                                        };
                                        crate::ui::accessible_option_button(
                                            row()
                                                .w_full()
                                                .min_h(row_height)
                                                .pl(indent)
                                                .pr(8.0)
                                                .py(3.0)
                                                .center_y()
                                                .radius(5.0)
                                                .fill(active_fill)
                                                .hover(c.hover)
                                                .press(c.pressed)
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
                                                        .truncate()
                                                        .a11y_hidden(),
                                                ),
                                            label,
                                            is_active,
                                            true,
                                            &panel_kit,
                                            move |s: &mut State, tx: &mut Tx| {
                                                if let Some(doc) = s.active_document_mut() {
                                                    doc.active_heading =
                                                        Some(key_for_state.clone());
                                                    if doc.mode == DocumentMode::Source {
                                                        doc.refresh_source_headings_if_dirty();
                                                        if let Some(offset) = doc
                                                            .cached_headings
                                                            .iter()
                                                            .find(|h| h.key == key_for_state)
                                                            .map(|h| h.offset)
                                                        {
                                                            doc.jump_to_source_offset(offset, tx);
                                                        }
                                                        return;
                                                    }
                                                    if doc.mode == DocumentMode::Split {
                                                        let now = tx.clock();
                                                        doc.lock_split_scroll(
                                                            ScrollOrigin::Source,
                                                            now,
                                                        );
                                                        if let Some(offset) = doc
                                                            .cached_headings
                                                            .iter()
                                                            .find(|h| h.key == key_for_state)
                                                            .map(|h| h.offset)
                                                        {
                                                            doc.source_scroll_y = doc
                                                                .source_scroll_y_for_offset(offset);
                                                            doc.jump_to_source_offset(offset, tx);
                                                        }
                                                    }
                                                }
                                                tx.scroll_key_to(key.clone(), 24.0);
                                            },
                                        )
                                    },
                                )
                            },
                        )
                }
                Some(_) => col()
                    .key(format!("outline-list-empty-{tab_id}"))
                    .w_full()
                    .gap(2.0)
                    .padding(8.0)
                    .pb(48.0)
                    .child(
                        row()
                            .w_full()
                            .min_h(k.text_size(32.0).round())
                            .px(10.0)
                            .py(4.0)
                            .center_y()
                            .child(text(t.no_headings).font(k.ty.small).color(c.text_faint)),
                    ),
                None => col()
                    .key(format!("outline-list-empty-{tab_id}"))
                    .w_full()
                    .gap(2.0)
                    .padding(8.0)
                    .pb(48.0)
                    .child(
                        row()
                            .w_full()
                            .min_h(k.text_size(32.0).round())
                            .px(10.0)
                            .py(4.0)
                            .center_y()
                            .child(
                                text(t.outline_no_document)
                                    .font(k.ty.small)
                                    .color(c.text_faint),
                            ),
                    ),
            };
            col()
                .key("outline-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list)
                .scroll_bar(k)
        }
    };

    let max_width = outline_max_width(body_w);
    let can_narrow = width > OUTLINE_MIN_WIDTH + 0.01;
    let can_widen = width < max_width - 0.01;

    let narrow_button = IconButton::new(&glyphs::CHEVRON_LEFT)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(t.narrow_sidebar)
        .help(t.narrow_sidebar)
        .disabled(!can_narrow)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.outline_drag = None;
            s.outline_width = clamp_outline_width(s.outline_width - OUTLINE_KEY_STEP_LARGE, body_w);
            s.persist_config();
            tx.instant();
        })
        .build(k)
        .key("outline-resize-narrow");

    let widen_button = IconButton::new(&glyphs::CHEVRON_RIGHT)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(t.widen_sidebar)
        .help(t.widen_sidebar)
        .disabled(!can_widen)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.outline_drag = None;
            s.outline_width = clamp_outline_width(s.outline_width + OUTLINE_KEY_STEP_LARGE, body_w);
            s.persist_config();
            tx.instant();
        })
        .build(k)
        .key("outline-resize-widen");

    col()
        .key("outline-panel")
        .w(width)
        .h_full()
        .fill(outline_surface_bg(k))
        .child(
            row()
                .w_full()
                .min_h(k.text_size(48.0).round())
                .pl(48.0)
                .pr(8.0)
                .py(6.0)
                .gap(4.0)
                .justify_end()
                .center_y()
                .child(narrow_button)
                .child(widen_button),
        )
        .child(row().w_full().px(10.0).pb(8.0).child(mode_switcher))
        .child(body)
}

pub(crate) fn outline_resize_handle(
    outline_w: f32,
    body_w: f32,
    dragging: bool,
    drawer_spring: Spring,
    reduced_motion: bool,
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
        indicator = indicator.group_opacity(0.0, 1.0);
        if !reduced_motion {
            indicator = indicator.group_motion(
                Curve::tween(0.10, Easing::EASE_OUT),
                Curve::tween(0.14, Easing::EASE_IN_OUT),
            );
        }
    }

    let handle = el()
        .key("outline-resize-handle")
        .role("separator")
        .orientation(Orientation::Vertical)
        .label(strings(lang).resize_outline)
        .focusable(true)
        .cursor(Cursor::ResizeColumn)
        .pin(Some(outline_w - overhang), Some(0.0), None, Some(0.0))
        .w(OUTLINE_HANDLE_WIDTH)
        .fill(Color::TRANSPARENT)
        .hover_group_pointer()
        .motion(drawer_spring)
        .transition(Transition::none())
        .on_key(move |s: &mut State, ev, tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
                return false;
            }
            let next = match &ev.key {
                Key::Left => {
                    let step = if ev.mods.shift {
                        OUTLINE_KEY_STEP_LARGE
                    } else {
                        OUTLINE_KEY_STEP
                    };
                    Some(clamp_outline_width(s.outline_width - step, body_w))
                }
                Key::Right => {
                    let step = if ev.mods.shift {
                        OUTLINE_KEY_STEP_LARGE
                    } else {
                        OUTLINE_KEY_STEP
                    };
                    Some(clamp_outline_width(s.outline_width + step, body_w))
                }
                Key::Home if !ev.mods.shift => Some(clamp_outline_width(OUTLINE_MIN_WIDTH, body_w)),
                Key::End if !ev.mods.shift => Some(outline_max_width(body_w)),
                Key::Enter if !ev.mods.shift => {
                    Some(clamp_outline_width(OUTLINE_PANEL_WIDTH, body_w))
                }
                Key::Text(t) if !ev.mods.shift && t == " " => {
                    Some(clamp_outline_width(OUTLINE_PANEL_WIDTH, body_w))
                }
                _ => None,
            };
            let Some(next) = next else {
                return false;
            };
            s.outline_drag = None;
            s.outline_width = next;
            s.persist_config();
            tx.instant();
            true
        })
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
        .child(indicator);
    k.focus_ring(handle, 2.0, 2.0)
}

#[cfg(test)]
std::thread_local! {
    static MINIMAP_DASHES_REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MINIMAP_ROWS_REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OUTLINE_PANEL_ROWS_REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_outline_minimap_rebuild_counts() {
    MINIMAP_DASHES_REBUILDS.with(|c| c.set(0));
    MINIMAP_ROWS_REBUILDS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn outline_minimap_rebuild_counts() -> (usize, usize) {
    let dashes = MINIMAP_DASHES_REBUILDS.with(|c| c.get());
    let rows = MINIMAP_ROWS_REBUILDS.with(|c| c.get());
    (dashes, rows)
}

#[cfg(test)]
pub(crate) fn reset_outline_panel_rebuild_count() {
    OUTLINE_PANEL_ROWS_REBUILDS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn outline_panel_rebuild_count() -> usize {
    OUTLINE_PANEL_ROWS_REBUILDS.with(|c| c.get())
}

pub(crate) fn collapsed_minimap_dash_limit(heading_count: usize, body_h: f32) -> usize {
    if heading_count == 0 {
        return 0;
    }
    let max_h = (body_h - 140.0).max(160.0);
    let gap = if heading_count > 24 { 4.0 } else { 6.0 };
    let inner_h = (max_h - 16.0).max(0.0);
    let min_step = 1.5 + gap;
    let max_visible = ((inner_h + gap) / min_step).ceil() as usize + 4;
    heading_count.min(max_visible)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn outline_minimap(
    headings: &[Heading],
    active_key: Option<&str>,
    tab_id: u64,
    structure_rev: u64,
    expanded: bool,
    body_h: f32,
    reduced_motion: bool,
    lang: Language,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = k.dark;

    let child = if expanded {
        let minimap_kit = k.clone();
        let text_scale_bits = k.text_scale().to_bits();
        let row_height = crate::ui::scaled_height(k, 28.0);
        let rows = col()
            .key(format!("outline-minimap-rows-{tab_id}"))
            .w_full()
            .gap(1.0)
            .padding(6.0)
            .growth(GrowthSpec::default())
            .virtual_overscan(0.5, 0.5)
            .virtual_rows_version((tab_id, structure_rev, lang, dark, text_scale_bits))
            .virtual_rows(
                headings.len(),
                row_height,
                |s: &State, i: usize| -> Cow<'_, str> {
                    let Some(doc) = s.active_document() else {
                        return Cow::Borrowed("empty-minimap-row");
                    };
                    if let Some(h) = doc.cached_headings.get(i) {
                        Cow::Owned(format!("minimap-row-{}", h.key))
                    } else {
                        Cow::Borrowed("empty-minimap-row")
                    }
                },
                move |s: &State, idx: usize| -> El {
                    let Some(doc) = s.active_document() else {
                        return el().key("empty-minimap-row");
                    };
                    let Some(h) = doc.cached_headings.get(idx) else {
                        return el().key("empty-minimap-row");
                    };
                    let doc_tab_id = s.active_tab().id;
                    let is_active = doc.active_heading_key() == Some(h.key.as_str());
                    let row_key = format!("minimap-row-{}", h.key);
                    memo(
                        row_key,
                        (
                            doc_tab_id,
                            doc.structure_rev,
                            is_active,
                            lang,
                            dark,
                            text_scale_bits,
                        ),
                        || {
                            #[cfg(test)]
                            MINIMAP_ROWS_REBUILDS.with(|count| count.set(count.get() + 1));
                            let c = &minimap_kit.c;
                            let h1_dash =
                                minimap_kit.alpha(c.text_base, if dark { 0.36 } else { 0.30 });
                            let row_sub_dash =
                                minimap_kit.alpha(c.text_base, if dark { 0.24 } else { 0.20 });
                            let key_for_state = h.key.clone();
                            let key_for_scroll = h.key.clone();
                            let label = jump_to_heading(lang, &h.text);
                            let indent_extra = (h.level.saturating_sub(2).min(3) as f32) * 10.0;
                            let slot_w = 14.0 + indent_extra;
                            let dash_slot = if is_active {
                                let w = if h.level <= 2 { 12.0 } else { 8.0 };
                                row()
                                    .w(slot_w)
                                    .pl(indent_extra)
                                    .center_y()
                                    .child(el().w(w).h(2.0).radius(1.0).fill(c.border_focus))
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

                            let mut minimap_row = crate::ui::with_selected_state(
                                crate::ui::scaled_row_height(
                                    row()
                                        .role("button")
                                        .label(label)
                                        .focusable(true)
                                        .press_on_return()
                                        .cursor(Cursor::Pointer)
                                        .w_full(),
                                    &minimap_kit,
                                    28.0,
                                    3.0,
                                )
                                .px(8.0)
                                .gap(8.0)
                                .center_y()
                                .radius(6.0)
                                .hover(c.hover)
                                .press(c.pressed)
                                .on_focus_change(|s: &mut State, focused, tx| {
                                    if !focused
                                        && !s.outline_minimap_hovered
                                        && !tx.focus_within("outline-minimap-anchor")
                                    {
                                        s.outline_minimap_open = false;
                                        s.clear_overlay_focus(OverlayKind::OutlineMinimap);
                                    }
                                })
                                .on_press(move |s: &mut State, tx: &mut Tx| {
                                    if let Some(doc) = s.active_document_mut() {
                                        doc.active_heading = Some(key_for_state.clone());
                                    }
                                    tx.scroll_key_to(key_for_scroll.clone(), 24.0);
                                    if !s.has_overlay_focus(OverlayKind::OutlineMinimap)
                                        && s.outline_minimap_hovered
                                    {
                                        tx.blur();
                                    }
                                })
                                .child(dash_slot)
                                .child(
                                    text(h.text.clone())
                                        .font(if h.level == 1 || is_active {
                                            minimap_kit.ty.ui_medium
                                        } else {
                                            minimap_kit.ty.ui_compact
                                        })
                                        .color(if is_active { c.text_base } else { c.text_muted })
                                        .truncate()
                                        .grow(1.0)
                                        .min_w(0.0),
                                ),
                                is_active,
                            );
                            if is_active {
                                minimap_row = minimap_row.current(Current::Location);
                            }
                            crate::ui::focusable_button_ring(minimap_row, &minimap_kit)
                        },
                    )
                },
            );

        let card_transition = if reduced_motion {
            Transition::none()
        } else {
            Transition::scale_anchor(0.96, Vec2::new(0.0, 0.0)).springs(SpringPair {
                enter: Spring::new(0.20, 0.0),
                exit: Spring::new(0.15, 0.0),
            })
        };
        let border_color = k.alpha(c.text_base, if dark { 0.14 } else { 0.09 });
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
        let dash_transition = if reduced_motion {
            Transition::none()
        } else {
            Transition::opacity().springs(SpringPair {
                enter: Spring::new(0.16, 0.0),
                exit: Spring::new(0.10, 0.0),
            })
        };
        let visible_count = collapsed_minimap_dash_limit(headings.len(), body_h);
        let (h1_dash, sub_dash) = minimap_dash_colors(k);
        let mut dashes = col().gap(if headings.len() > 24 { 4.0 } else { 6.0 });
        for h in &headings[..visible_count] {
            let is_active = active_key == Some(h.key.as_str());
            let (w, height, radius) = match h.level {
                1 => (16.0, 2.5, 1.25),
                2 => (11.0, 2.0, 1.0),
                _ => (7.0, 1.5, 0.75),
            };
            let color = if is_active {
                c.border_focus
            } else if h.level == 1 {
                h1_dash
            } else {
                sub_dash
            };
            dashes = dashes.child(memo(
                format!("minimap-dash-{}", h.key),
                (tab_id, structure_rev, is_active, dark),
                || {
                    #[cfg(test)]
                    MINIMAP_DASHES_REBUILDS.with(|count| count.set(count.get() + 1));
                    el().w(w).h(height).radius(radius).fill(color)
                },
            ));
        }
        let t = strings(lang);
        crate::ui::focusable_button_ring(
            crate::ui::accessible_disclosure_button(
                crate::ui::ensure_min_target(
                    col()
                        .key("outline-minimap")
                        .role("button")
                        .label(t.outline_minimap)
                        .focusable(true)
                        .px(6.0)
                        .py(8.0)
                        .max_h((body_h - 140.0).max(160.0))
                        .clip_soft(0.0)
                        .cursor(Cursor::Pointer)
                        .transition(dash_transition)
                        .on_key(|s: &mut State, ev, tx| {
                            let activate =
                                ev.key == Key::Enter || matches!(&ev.key, Key::Text(t) if t == " ");
                            if !activate {
                                return false;
                            }
                            if s.outline_minimap_open {
                                s.dismiss_outline_minimap(tx);
                            } else {
                                s.open_outline_minimap_keyboard(tx);
                            }
                            true
                        })
                        .on_press(|s: &mut State, tx: &mut Tx| {
                            if !s.outline_minimap_open {
                                s.outline_minimap_open = true;
                                s.outline_minimap_dismissed_while_hovered = false;
                                tx.live_only();
                            }
                        })
                        .child(dashes),
                ),
                false,
                Some("outline-minimap-card"),
            ),
            k,
        )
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
            s.outline_minimap_hovered = inside;
            if inside {
                if !s.outline_minimap_dismissed_while_hovered && !s.outline_minimap_open {
                    s.outline_minimap_open = true;
                } else {
                    tx.live_only();
                }
            } else {
                s.outline_minimap_dismissed_while_hovered = false;
                if s.outline_minimap_open && !tx.focus_within("outline-minimap-anchor") {
                    s.outline_minimap_open = false;
                    s.clear_overlay_focus(OverlayKind::OutlineMinimap);
                } else {
                    tx.live_only();
                }
            }
        })
        .transition(Transition::none())
        .child(child)
}

pub(crate) fn files_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(menu) = s.files_menu else {
        return;
    };
    let lang = s.appearance.language;
    let t = strings(lang);
    match menu.kind {
        FilesMenuKind::RecentFolders => {
            let mut m = Menu::new("files-recent-folders-menu")
                .label(t.recent_folders)
                .at(menu.x, menu.y)
                .min_width(216.0)
                .open(true)
                .on_close_tx(|s: &mut State, tx: &mut Tx| {
                    s.dismiss_files_menu(tx);
                });
            for (index, path) in s.recent_folders.iter().enumerate() {
                let name = file_name(path);
                let parent = parent_name(path);
                let label = recent_folder_label(lang, &name, parent.as_deref());
                let target = path.clone();
                m = m.item(
                    MenuItem::new(label)
                        .key(format!("files-recent-folder-{index}"))
                        .on_select(move |s: &mut State| {
                            s.open_recent_folder(&target);
                        }),
                );
            }
            if !s.recent_folders.is_empty() {
                m = m.separator();
            }
            m = m.item(
                MenuItem::new(t.open_another_folder)
                    .key("files-menu-open-folder")
                    .on_select_tx(|s: &mut State, tx: &mut Tx| {
                        s.files_menu = None;
                        s.clear_overlay_focus(OverlayKind::FilesMenu);
                        request_open_folder(s, tx);
                    }),
            );
            let _ = m.build(k, overlays);
        }
        FilesMenuKind::NewTemplate => {
            let mut m = Menu::new("files-template-menu")
                .label(t.new_from_template)
                .at(menu.x, menu.y)
                .min_width(204.0)
                .open(true)
                .on_close_tx(|s: &mut State, tx: &mut Tx| {
                    s.dismiss_files_menu(tx);
                });
            for &tmpl in StarterTemplate::ALL {
                m = m.item(
                    MenuItem::new(tmpl.title(lang))
                        .key(format!("files-template-{}", tmpl.id()))
                        .on_select(move |s: &mut State| {
                            s.files_menu = None;
                            s.clear_overlay_focus(OverlayKind::FilesMenu);
                            s.create_file_in_root_from_template(tmpl);
                        }),
                );
            }
            let _ = m.build(k, overlays);
        }
    }
}
