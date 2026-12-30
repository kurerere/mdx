use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Component, Path};

use crate::app::*;
use crate::document::*;
use crate::i18n;
use crate::i18n::{Language, strings, tab_words};
use crate::input::{toggle_document_mode, toggle_split_mode};
use crate::settings::SETTINGS_ICON;
use crate::shortcuts::ShortcutAction;
use crate::ui::*;
use crate::updater;
use crate::windows::{detach_tab_to_new_window, handle_tab_tear_move, handle_tab_tear_out};
use rune::{Align, ChromeInsets, Cx, El, Key, Side, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::shell::{
    TabItem, TabItemStatus, TabOrientation, TabOverflow, TabReorder, TabStrip, TearOutSpec,
    WindowTitlebar,
};
use rune_kit::{
    ControlSize, IconButton, IconButtonVariant, Kit, Loader, Menu, MenuItem, ScrollBar, glyphs,
};

pub(crate) fn scaled_dialog_width(k: &Kit, base_w: f32, viewport: [f32; 2]) -> f32 {
    let max_w = (viewport[0] - 32.0).max(280.0).min(viewport[0]);
    crate::ui::scaled_width(k, base_w).min(max_w)
}

pub(crate) fn scaled_dialog_max_height(viewport: [f32; 2]) -> f32 {
    (viewport[1] - 32.0).max(160.0).min(viewport[1])
}

pub(crate) const SAVE_CONFLICT_SIDE_BY_SIDE_MIN_WIDTH: f32 = 640.0;

pub(crate) fn effective_save_conflict_diff_view(
    preferred: SaveConflictDiffView,
    k: &Kit,
    viewport: [f32; 2],
) -> SaveConflictDiffView {
    if preferred == SaveConflictDiffView::SideBySide {
        let available_w = scaled_dialog_width(k, 880.0, viewport);
        let min_w = crate::ui::scaled_width(k, SAVE_CONFLICT_SIDE_BY_SIDE_MIN_WIDTH);
        if available_w < min_w {
            return SaveConflictDiffView::Unified;
        }
    }
    preferred
}

pub(crate) fn unsaved_confirm_dialog(
    s: &State,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
) {
    let Some(action) = s.unsaved_confirm else {
        return;
    };
    let lang = s.appearance.language;
    let t = strings(lang);
    let surface = confirm_dialog::confirm_surface_tokens(k);
    let btn_kit = confirm_dialog::confirm_button_kit(k, confirm_dialog::CONFIRM_BUTTON_PAD_X);

    if let UnsavedConfirmAction::ReloadTab(tab_id) = action {
        let name = s
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.title(lang))
            .unwrap_or_else(|| t.untitled_doc.to_owned());
        let a11y_desc = i18n::reload_confirm_description(lang, &name);
        let body = match lang {
            Language::Zh => confirm_dialog::inline_emphasis_text(
                "",
                &name,
                " 有未保存的更改。从磁盘重新加载将会丢失这些更改。",
                k.c.text_muted,
                k.c.text_base,
                k,
            ),
            Language::En => confirm_dialog::inline_emphasis_text(
                "",
                &name,
                " has unsaved changes. Reloading from disk will discard them.",
                k.c.text_muted,
                k.c.text_base,
                k,
            ),
        };
        let cancel_btn =
            confirm_dialog::confirm_secondary_button(t.unsaved_cancel, &btn_kit, surface)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.close_unsaved_confirm(tx);
                })
                .build(&btn_kit)
                .key("unsaved-confirm-cancel")
                .autofocus();
        let reload_btn =
            confirm_dialog::confirm_danger_soft_button(t.reload_confirm_action, &btn_kit, surface)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.unsaved_confirm = None;
                    s.pending_after_save = None;
                    reload_tab_from_disk_force(s, tab_id, tx);
                    s.restore_overlay_focus(OverlayKind::UnsavedConfirm, None, tx);
                })
                .build(&btn_kit)
                .key("unsaved-confirm-reload");

        confirm_dialog::build_confirm_dialog(
            "unsaved-confirm",
            t.reload_confirm_title,
            a11y_desc,
            body,
            None,
            vec![cancel_btn, reload_btn],
            k,
            viewport,
            overlays,
            |s: &mut State, tx: &mut Tx| {
                s.close_unsaved_confirm(tx);
            },
        );
        return;
    }

    let dirty_ids = s.dirty_tabs_for(action);
    let names: Vec<String> = if matches!(
        action,
        UnsavedConfirmAction::QuitApp | UnsavedConfirmAction::RestartForUpdate
    ) {
        dirty_ids
            .iter()
            .filter_map(|&id| s.tab_title_any_window(id, lang))
            .collect()
    } else {
        s.tabs
            .iter()
            .filter(|tab| dirty_ids.contains(&tab.id))
            .map(|tab| tab.title(lang))
            .collect()
    };
    let a11y_desc = i18n::unsaved_confirm_description(lang, &names);
    let body = if names.len() == 1 {
        let single = &names[0];
        match lang {
            Language::Zh => confirm_dialog::inline_emphasis_text(
                "",
                single,
                " 有未保存的更改。如果关闭，更改将会丢失。",
                k.c.text_muted,
                k.c.text_base,
                k,
            ),
            Language::En => confirm_dialog::inline_emphasis_text(
                "Do you want to save the changes made to ",
                single,
                "? Your changes will be lost if you don't save them.",
                k.c.text_muted,
                k.c.text_base,
                k,
            ),
        }
    } else {
        let lead = match lang {
            Language::Zh => format!(
                "以下 {} 个文档有未保存的更改，关闭后更改将会丢失：",
                names.len()
            ),
            Language::En => format!(
                "{} documents have unsaved changes. Your changes will be lost if you don't save them:",
                names.len()
            ),
        };
        col()
            .w_full()
            .child(
                text(lead)
                    .font(confirm_dialog::confirm_body_style(k))
                    .color(k.c.text_muted)
                    .wrap()
                    .w_full(),
            )
            .child(confirm_dialog::compact_file_list(
                "unsaved-confirm-file",
                &names,
                lang,
                k,
            ))
    };

    let ghost_kit =
        confirm_dialog::confirm_button_kit(k, confirm_dialog::CONFIRM_GHOST_BUTTON_PAD_X);
    let discard_btn = confirm_dialog::confirm_danger_ghost_button(t.unsaved_discard, &ghost_kit)
        .on_press(|s: &mut State, tx: &mut Tx| {
            if let Some(action) = s.unsaved_confirm.take() {
                s.pending_after_save = None;
                execute_close_action_force(s, action, tx);
            }
        })
        .build(&ghost_kit)
        .ml(-confirm_dialog::CONFIRM_GHOST_BUTTON_PAD_X)
        .key("unsaved-confirm-discard");

    let cancel_btn = confirm_dialog::confirm_secondary_button(t.unsaved_cancel, &btn_kit, surface)
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.close_unsaved_confirm(tx);
        })
        .build(&btn_kit)
        .key("unsaved-confirm-cancel")
        .autofocus();

    let save_btn = confirm_dialog::confirm_primary_button(t.unsaved_save, &btn_kit, surface)
        .on_press(|s: &mut State, tx: &mut Tx| {
            if let Some(action) = s.unsaved_confirm.take() {
                continue_pending_save_and_close(s, action, tx);
            }
        })
        .build(&btn_kit)
        .key("unsaved-confirm-save");

    confirm_dialog::build_confirm_dialog(
        "unsaved-confirm",
        t.unsaved_confirm_title,
        a11y_desc,
        body,
        Some(discard_btn),
        vec![cancel_btn, save_btn],
        k,
        viewport,
        overlays,
        |s: &mut State, tx: &mut Tx| {
            s.close_unsaved_confirm(tx);
        },
    );
}

pub(crate) fn save_conflict_dialog(s: &State, k: &Kit, viewport: [f32; 2], overlays: &mut Vec<El>) {
    let Some(conflict) = &s.save_conflict else {
        return;
    };
    let lang = s.appearance.language;
    let t = strings(lang);
    let name = s
        .tabs
        .iter()
        .find(|tab| tab.id == conflict.tab_id)
        .map(|tab| tab.title(lang))
        .unwrap_or_else(|| file_name(&conflict.path));
    let desc = i18n::save_conflict_description(lang, &name);

    let view_mode = effective_save_conflict_diff_view(conflict.view_mode, k, viewport);
    let side_by_side_available =
        effective_save_conflict_diff_view(SaveConflictDiffView::SideBySide, k, viewport)
            == SaveConflictDiffView::SideBySide;
    let diff = &conflict.diff;
    let diff_colors = diff_palette(k);
    let added_fg = diff_colors.added_fg;
    let added_bg = diff_colors.added_bg;
    let removed_fg = diff_colors.removed_fg;
    let removed_bg = diff_colors.removed_bg;
    let surface = surface::surface_tokens(k);
    let surface_bg = surface.recessed;
    let header_bg = surface::secondary_fill(k, surface.recessed);
    let mono_style = rune::TextStyle {
        size: k.text_size(12.0),
        line_height: k.text_size(18.0),
        ..k.ty.mono
    };
    let gutter_style = rune::TextStyle {
        size: k.text_size(11.0),
        line_height: k.text_size(18.0),
        ..k.ty.mono
    };
    let meta_style = scaled_text_style(k, 12.0, 500.0, 16.0);

    let mut summary_left = row().gap(8.0).center_y().flex_wrap().min_w(0.0);
    if diff.fallback.is_none() {
        summary_left = summary_left
            .child(
                text(format!("+{}", diff.added_lines))
                    .font(rune::TextStyle {
                        weight: 600.0,
                        ..mono_style
                    })
                    .color(added_fg)
                    .key("save-conflict-added-count"),
            )
            .child(
                text(format!("-{}", diff.removed_lines))
                    .font(rune::TextStyle {
                        weight: 600.0,
                        ..mono_style
                    })
                    .color(removed_fg)
                    .key("save-conflict-removed-count"),
            );
        if diff.truncated {
            summary_left = summary_left.child(
                text(t.save_conflict_diff_truncated)
                    .font(meta_style)
                    .color(k.c.text_muted)
                    .key("save-conflict-truncated-note"),
            );
        }
    }

    let toggle_kit = surface::compact_button_kit(k, 26.0, 10.0);
    let unified_btn = if view_mode == SaveConflictDiffView::Unified {
        surface::compact_primary_button(t.save_conflict_diff_unified, &toggle_kit, surface)
    } else {
        surface::compact_secondary_button(t.save_conflict_diff_unified, &toggle_kit, surface.card)
    };
    let side_btn = if view_mode == SaveConflictDiffView::SideBySide {
        surface::compact_primary_button(t.save_conflict_diff_side_by_side, &toggle_kit, surface)
    } else {
        surface::compact_secondary_button(
            t.save_conflict_diff_side_by_side,
            &toggle_kit,
            surface.card,
        )
    };
    let mode_toggle = row()
        .gap(4.0)
        .center_y()
        .flex_wrap()
        .min_w(0.0)
        .shrink()
        .child(with_pressed_state(
            unified_btn
                .on_press(|s: &mut State, _tx: &mut Tx| {
                    if let Some(c) = &mut s.save_conflict {
                        c.view_mode = SaveConflictDiffView::Unified;
                    }
                })
                .build(&toggle_kit)
                .key("save-conflict-view-unified"),
            view_mode == SaveConflictDiffView::Unified,
        ))
        .child(with_pressed_state(
            side_btn
                .disabled(!side_by_side_available)
                .on_press(|s: &mut State, _tx: &mut Tx| {
                    if let Some(c) = &mut s.save_conflict {
                        c.view_mode = SaveConflictDiffView::SideBySide;
                    }
                })
                .build(&toggle_kit)
                .key("save-conflict-view-side-by-side"),
            view_mode == SaveConflictDiffView::SideBySide,
        ));

    let toolbar = row()
        .key("save-conflict-toolbar")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .flex_wrap()
        .child(summary_left.grow(1.0).min_w(0.0))
        .child(mode_toggle);

    let gutter_w = k.text_size(32.0);
    let sign_w = k.text_size(12.0);
    let format_line_no = |n: Option<usize>| -> String {
        match n {
            Some(v) => format!("{v:>4}"),
            None => String::new(),
        }
    };

    let mut diff_list = col().w_full();
    if let Some(fallback) = diff.fallback {
        let note = match fallback {
            SaveConflictDiffFallback::NonUtf8 => t.save_conflict_diff_non_utf8,
            SaveConflictDiffFallback::Unreadable => t.save_conflict_diff_unreadable,
        };
        diff_list = diff_list.child(
            row().w_full().px(12.0).py(18.0).center().child(
                text(note)
                    .font(meta_style)
                    .color(k.c.text_muted)
                    .key("save-conflict-diff-fallback"),
            ),
        );
    } else if diff.rows.is_empty() {
        diff_list = diff_list.child(
            row().w_full().px(12.0).py(18.0).center().child(
                text(t.save_conflict_diff_identical)
                    .font(meta_style)
                    .color(k.c.text_muted)
                    .key("save-conflict-diff-identical"),
            ),
        );
    } else if view_mode == SaveConflictDiffView::Unified {
        for diff_row in &diff.rows {
            match diff_row.kind {
                SaveConflictDiffRowKind::Separator { skipped_lines } => {
                    diff_list = diff_list.child(
                        row()
                            .w_full()
                            .px(10.0)
                            .py(3.0)
                            .fill(header_bg)
                            .center()
                            .child(
                                text(i18n::save_conflict_diff_skipped_lines(lang, skipped_lines))
                                    .font(gutter_style)
                                    .color(k.c.text_muted),
                            ),
                    );
                }
                SaveConflictDiffRowKind::Context
                | SaveConflictDiffRowKind::Removed
                | SaveConflictDiffRowKind::Added => {
                    let (prefix, bg, sign_color) = match diff_row.kind {
                        SaveConflictDiffRowKind::Removed => ("-", Some(removed_bg), removed_fg),
                        SaveConflictDiffRowKind::Added => ("+", Some(added_bg), added_fg),
                        SaveConflictDiffRowKind::Context => (" ", None, k.c.text_muted),
                        SaveConflictDiffRowKind::Separator { .. } => unreachable!(),
                    };
                    let mut line_el = row()
                        .w_full()
                        .px(8.0)
                        .py(1.5)
                        .gap(6.0)
                        .child(
                            text(format_line_no(diff_row.disk_line))
                                .font(gutter_style)
                                .color(k.c.text_muted)
                                .w(gutter_w)
                                .nowrap(),
                        )
                        .child(
                            text(format_line_no(diff_row.memory_line))
                                .font(gutter_style)
                                .color(k.c.text_muted)
                                .w(gutter_w)
                                .nowrap(),
                        )
                        .child(
                            text(prefix)
                                .font(rune::TextStyle {
                                    weight: 600.0,
                                    ..mono_style
                                })
                                .color(sign_color)
                                .w(sign_w)
                                .nowrap(),
                        )
                        .child(
                            text(if diff_row.text.is_empty() {
                                " "
                            } else {
                                diff_row.text.as_str()
                            })
                            .font(mono_style)
                            .color(k.c.text_base)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                        );
                    if let Some(fill) = bg {
                        line_el = line_el.fill(fill);
                    }
                    diff_list = diff_list.child(line_el);
                }
            }
        }
    } else {
        for pair in diff.side_by_side_rows() {
            if let Some(skipped) = pair.separator_skipped {
                diff_list = diff_list.child(
                    row()
                        .w_full()
                        .px(10.0)
                        .py(3.0)
                        .fill(header_bg)
                        .center()
                        .child(
                            text(i18n::save_conflict_diff_skipped_lines(lang, skipped))
                                .font(gutter_style)
                                .color(k.c.text_muted),
                        ),
                );
                continue;
            }
            let (left_sign, left_sign_color) = if pair.disk_removed {
                ("-", removed_fg)
            } else {
                (" ", k.c.text_muted)
            };
            let mut left = row()
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .py(1.5)
                .gap(6.0)
                .child(
                    text(format_line_no(pair.disk_line))
                        .font(gutter_style)
                        .color(k.c.text_muted)
                        .w(gutter_w)
                        .nowrap(),
                )
                .child(
                    text(left_sign)
                        .font(rune::TextStyle {
                            weight: 600.0,
                            ..mono_style
                        })
                        .color(left_sign_color)
                        .w(sign_w)
                        .nowrap(),
                )
                .child(
                    text(
                        pair.disk_text
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(" "),
                    )
                    .font(mono_style)
                    .color(if pair.disk_removed {
                        removed_fg
                    } else {
                        k.c.text_base
                    })
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                );
            if pair.disk_removed {
                left = left.fill(removed_bg);
            }

            let (right_sign, right_sign_color) = if pair.memory_added {
                ("+", added_fg)
            } else {
                (" ", k.c.text_muted)
            };
            let mut right = row()
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .py(1.5)
                .gap(6.0)
                .child(
                    text(format_line_no(pair.memory_line))
                        .font(gutter_style)
                        .color(k.c.text_muted)
                        .w(gutter_w)
                        .nowrap(),
                )
                .child(
                    text(right_sign)
                        .font(rune::TextStyle {
                            weight: 600.0,
                            ..mono_style
                        })
                        .color(right_sign_color)
                        .w(sign_w)
                        .nowrap(),
                )
                .child(
                    text(
                        pair.memory_text
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(" "),
                    )
                    .font(mono_style)
                    .color(if pair.memory_added {
                        added_fg
                    } else {
                        k.c.text_base
                    })
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                );
            if pair.memory_added {
                right = right.fill(added_bg);
            }

            diff_list = diff_list.child(
                row()
                    .w_full()
                    .child(left)
                    .child(subtle_vertical_rule(k))
                    .child(right),
            );
        }
    }

    let diff_height = (scaled_dialog_max_height(viewport) * 0.45).clamp(72.0, 340.0);
    let mut diff_frame = col()
        .w_full()
        .fill(surface_bg)
        .radius(10.0)
        .clip_rounded(10.0);

    if view_mode == SaveConflictDiffView::SideBySide && diff.fallback.is_none() {
        diff_frame = diff_frame
            .child(
                row()
                    .w_full()
                    .fill(header_bg)
                    .child(
                        row().grow(1.0).min_w(0.0).px(10.0).py(6.0).child(
                            text(t.save_conflict_diff_disk)
                                .font(meta_style)
                                .color(k.c.text_muted),
                        ),
                    )
                    .child(subtle_vertical_rule(k))
                    .child(
                        row().grow(1.0).min_w(0.0).px(10.0).py(6.0).child(
                            text(t.save_conflict_diff_memory)
                                .font(meta_style)
                                .color(k.c.text_muted),
                        ),
                    ),
            )
            .child(subtle_horizontal_rule(k));
    } else if diff.fallback.is_none() {
        diff_frame = diff_frame
            .child(
                row()
                    .w_full()
                    .fill(header_bg)
                    .px(10.0)
                    .py(6.0)
                    .gap(12.0)
                    .child(
                        text(format!("- {}", t.save_conflict_diff_disk))
                            .font(meta_style)
                            .color(removed_fg),
                    )
                    .child(
                        text(format!("+ {}", t.save_conflict_diff_memory))
                            .font(meta_style)
                            .color(added_fg),
                    ),
            )
            .child(subtle_horizontal_rule(k));
    }

    diff_frame = diff_frame.child(accessible_scroll_region(
        diff_list
            .h(diff_height)
            .min_h(0.0)
            .scroll_bar(k)
            .key("save-conflict-diff"),
        t.save_conflict_diff_label,
        k,
    ));

    let body = col().w_full().gap(10.0).child(toolbar).child(diff_frame);

    let btn_kit = surface::dialog_button_kit(k, surface::CONFIRM_BUTTON_PAD_X);
    let cancel_btn = surface::secondary_button(t.unsaved_cancel, &btn_kit, surface)
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.close_save_conflict(tx);
        })
        .build(&btn_kit)
        .key("save-conflict-cancel")
        .autofocus();
    let save_as_btn = surface::secondary_button(t.save_conflict_save_as, &btn_kit, surface)
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.resolve_save_conflict_save_as(tx);
        })
        .build(&btn_kit)
        .key("save-conflict-save-as");
    let reload_btn = surface::secondary_button(t.save_conflict_reload, &btn_kit, surface)
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.resolve_save_conflict_reload(tx);
        })
        .build(&btn_kit)
        .key("save-conflict-reload");
    let overwrite_btn = surface::danger_soft_button(t.save_conflict_overwrite, &btn_kit, surface)
        .on_press(|s: &mut State, tx: &mut Tx| {
            s.resolve_save_conflict_overwrite(tx);
        })
        .build(&btn_kit)
        .key("save-conflict-overwrite");

    let base_width = match view_mode {
        SaveConflictDiffView::Unified => 740.0,
        SaveConflictDiffView::SideBySide => 880.0,
    };

    let desc_el = match lang {
        Language::Zh => surface::inline_emphasis_text(
            "",
            &name,
            " 在磁盘上已被其他程序修改。直接覆盖会丢失磁盘上的最新更改，请选择覆盖、从磁盘重新加载或另存为新文件。",
            k.c.text_muted,
            k.c.text_base,
            k,
        ),
        Language::En => surface::inline_emphasis_text(
            "",
            &name,
            " has been modified on disk by another program. Overwriting will replace those changes. Choose to overwrite, reload from disk, or save to a different file.",
            k.c.text_muted,
            k.c.text_base,
            k,
        ),
    };

    surface::build_alert_modal(
        "save-conflict",
        t.save_conflict_title,
        desc,
        base_width,
        Some(desc_el),
        Some(body),
        None,
        vec![cancel_btn, save_as_btn, reload_btn, overwrite_btn],
        k,
        viewport,
        overlays,
        |s: &mut State, tx: &mut Tx| {
            s.close_save_conflict(tx);
        },
    );
}

pub(crate) fn recovery_prompt_dialog(
    s: &State,
    k: &Kit,
    viewport: [f32; 2],
    overlays: &mut Vec<El>,
) {
    let Some(prompt) = &s.recovery_prompt else {
        return;
    };
    let lang = s.appearance.language;
    let t = strings(lang);
    let has_conflicts = !prompt.conflicts.is_empty();
    let conflict_names = prompt.conflict_names();
    let desc = i18n::recovery_prompt_description(
        lang,
        prompt.untitled_count(),
        prompt.clean_file_count(),
        &conflict_names,
    );
    let (discard_label, accept_label) = if has_conflicts {
        (t.recovery_keep_disk, t.recovery_apply_recovered)
    } else {
        (t.recovery_discard_drafts, t.recovery_keep_recovered)
    };
    let (confirm_discard_label, confirm_discard_warning) = if has_conflicts {
        (
            t.recovery_confirm_discard_conflicts,
            t.recovery_confirm_discard_conflicts_warning,
        )
    } else {
        (
            t.recovery_confirm_discard_drafts,
            t.recovery_confirm_discard_drafts_warning,
        )
    };

    let mut items: Vec<(String, bool)> =
        Vec::with_capacity(prompt.conflicts.len() + prompt.recovered_tabs.len());
    for conflict in &prompt.conflicts {
        items.push((file_name(&conflict.path), true));
    }
    for rec in &prompt.recovered_tabs {
        let name = s
            .find_tab_any_window(rec.tab_id)
            .map(|tab| tab.title(lang))
            .unwrap_or_else(|| {
                if rec.is_untitled || rec.draft_id.is_empty() {
                    t.untitled_doc.to_owned()
                } else {
                    rec.draft_id.clone()
                }
            });
        items.push((name, false));
    }

    let surface = surface::surface_tokens(k);
    let mut body = col().w_full().gap(10.0);
    let mut has_body = false;
    if !items.is_empty() {
        has_body = true;
        let list_max_h = (scaled_dialog_max_height(viewport) * 0.30).clamp(64.0, 180.0);
        let surface_bg = surface.recessed;
        let item_style = scaled_text_style(k, 13.0, 500.0, 18.0);
        let tag_style = scaled_text_style(k, 11.0, 500.0, 14.0);
        let mut list = col().w_full().py(4.0);
        for (idx, (name, is_conflict)) in items.into_iter().enumerate() {
            let status_label = if is_conflict {
                t.recovery_status_conflict
            } else {
                t.recovery_status_recovered
            };
            let (tag_fg, tag_bg) = if is_conflict {
                (k.c.danger.fg, surface::danger_soft_fill(k, surface_bg))
            } else {
                (k.c.text_muted, surface::secondary_fill(k, surface_bg))
            };
            let item_row = row()
                .key(format!("recovery-prompt-item-{idx}"))
                .w_full()
                .px(12.0)
                .py(7.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(name)
                        .font(item_style)
                        .color(k.c.text_base)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    row()
                        .px(7.0)
                        .py(2.0)
                        .radius(5.0)
                        .fill(tag_bg)
                        .child(text(status_label).font(tag_style).color(tag_fg)),
                );
            if idx > 0 {
                list = list.child(subtle_horizontal_rule(k));
            }
            list = list.child(item_row);
        }
        let scroller = accessible_scroll_region(
            list.max_h(list_max_h)
                .min_h(0.0)
                .scroll_bar(k)
                .key("recovery-prompt-draft-list"),
            t.recovery_prompt_draft_list_label,
            k,
        );
        let list_frame = col()
            .w_full()
            .fill(surface_bg)
            .radius(10.0)
            .clip_rounded(10.0)
            .child(scroller);
        body = body.child(list_frame);
    }

    if prompt.confirming_discard {
        has_body = true;
        body = body.child(alert_banner(
            row()
                .key("recovery-prompt-discard-warning")
                .w_full()
                .px(12.0)
                .py(10.0)
                .radius(8.0)
                .fill(surface::danger_soft_fill(k, surface.card))
                .child(
                    text(confirm_discard_warning)
                        .font(k.ty.small)
                        .color(k.c.danger.fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        ));
    }

    let btn_kit = surface::dialog_button_kit(k, surface::CONFIRM_BUTTON_PAD_X);
    let trailing_actions = if prompt.confirming_discard {
        vec![
            surface::secondary_button(t.unsaved_cancel, &btn_kit, surface)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.cancel_discard_recovery_prompt(tx);
                })
                .build(&btn_kit)
                .key("recovery-prompt-cancel-discard")
                .autofocus(),
            surface::danger_soft_button(confirm_discard_label, &btn_kit, surface)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.discard_recovery_prompt(tx);
                })
                .build(&btn_kit)
                .key("recovery-prompt-confirm-discard"),
        ]
    } else {
        vec![
            surface::danger_soft_button(discard_label, &btn_kit, surface)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.begin_discard_recovery_prompt(tx);
                })
                .build(&btn_kit)
                .key("recovery-prompt-discard"),
            surface::primary_button(accept_label, &btn_kit, surface)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    s.accept_recovery_prompt(tx);
                })
                .build(&btn_kit)
                .key("recovery-prompt-accept")
                .autofocus(),
        ]
    };

    surface::build_standard_modal(
        "recovery-prompt",
        t.recovery_prompt_title,
        Some(desc),
        440.0,
        t.recovery_close,
        false,
        has_body.then_some(body),
        None,
        trailing_actions,
        k,
        viewport,
        overlays,
        |s: &mut State, tx: &mut Tx| {
            s.dismiss_recovery_prompt(tx);
        },
    );
}

fn parent_segments_reversed(path: &Path) -> Vec<String> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let mut segments = Vec::new();
    for comp in parent.components() {
        match comp {
            Component::Normal(s) => {
                let text = s.to_string_lossy();
                if !text.is_empty() {
                    segments.push(text.into_owned());
                }
            }
            Component::Prefix(prefix) => {
                let text = prefix.as_os_str().to_string_lossy();
                if !text.is_empty() {
                    segments.push(text.into_owned());
                }
            }
            Component::ParentDir => segments.push("..".to_owned()),
            Component::CurDir | Component::RootDir => {}
        }
    }
    segments.reverse();
    segments
}

fn format_disambiguated_label(name: &str, rev_parents: &[String], depth: usize) -> String {
    let take = depth.min(rev_parents.len());
    if take == 0 {
        return name.to_owned();
    }
    let mut out = String::new();
    for seg in rev_parents[..take].iter().rev() {
        out.push_str(seg);
        out.push('/');
    }
    out.push_str(name);
    out
}

pub(crate) fn disambiguated_tab_labels(tabs: &[Tab], lang: Language) -> Vec<String> {
    let mut labels: Vec<String> = Vec::with_capacity(tabs.len());
    let mut groups: HashMap<String, Vec<(usize, &Path)>> = HashMap::new();

    for (idx, tab) in tabs.iter().enumerate() {
        if let Some(path) = tab.as_document().and_then(OpenDocument::path) {
            let name = file_name(path);
            groups.entry(name.clone()).or_default().push((idx, path));
            labels.push(name);
        } else {
            labels.push(tab.title(lang));
        }
    }

    for (name, entries) in groups {
        if entries.len() < 2 {
            continue;
        }
        let rev_parents: Vec<Vec<String>> = entries
            .iter()
            .map(|(_, path)| parent_segments_reversed(path))
            .collect();
        let mut depths = vec![1usize; entries.len()];
        let mut candidates = vec![String::new(); entries.len()];

        loop {
            let mut counts: HashMap<&str, usize> = HashMap::with_capacity(entries.len());
            for i in 0..entries.len() {
                candidates[i] = format_disambiguated_label(&name, &rev_parents[i], depths[i]);
            }
            for cand in &candidates {
                *counts.entry(cand.as_str()).or_insert(0) += 1;
            }
            let mut expanded = false;
            for i in 0..entries.len() {
                if counts[candidates[i].as_str()] > 1 && depths[i] < rev_parents[i].len() {
                    depths[i] += 1;
                    expanded = true;
                }
            }
            if !expanded {
                break;
            }
        }

        for ((tab_idx, _), label) in entries.into_iter().zip(candidates) {
            labels[tab_idx] = label;
        }
    }

    labels
}

pub(crate) fn tab_bar(
    s: &State,
    insets: ChromeInsets,
    k: &Kit,
    cx: &Cx<State>,
    overlays: &mut Vec<El>,
) -> El {
    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let scaled_h = scaled_titlebar_height(k.text_scale());
    let height = if insets.height > 0.0 {
        insets.height.max(scaled_h)
    } else {
        scaled_h
    };
    let active_tab_id = s.active_tab().id;
    let active_id = s.active_tab().key_id();
    let window_opening = s.is_current_window_opening();
    let only_empty = s.tabs.len() == 1 && s.tabs[0].is_empty();
    let ctx_tab_id = s.tab_context_menu.as_ref().map(|m| m.tab_id);
    let tab_labels = disambiguated_tab_labels(&s.tabs, lang);
    let items = s.tabs.iter().zip(tab_labels).map(|(tab, label)| {
        let tab_id = tab.id;
        let doc = tab.as_document();
        let dirty = doc.is_some_and(OpenDocument::is_dirty);
        let status = if s.is_tab_busy(tab_id)
            || (window_opening && tab.is_empty() && tab_id == active_tab_id)
        {
            Some(TabItemStatus::Busy)
        } else if dirty {
            Some(TabItemStatus::Attention)
        } else if doc.is_some_and(|d| s.is_tab_saved_recently(tab_id, d.edit_rev)) {
            Some(TabItemStatus::Saved)
        } else {
            None
        };
        let mut item = TabItem::new(tab.key_id(), label)
            .icon(if tab.is_empty() {
                &MARKDOWN_MARK
            } else {
                &glyphs::FILE_TEXT
            })
            .status(status)
            .closable(!(only_empty && tab.is_empty()))
            .marked(ctx_tab_id == Some(tab_id));
        if let Some(path) = doc.and_then(OpenDocument::path) {
            item = item.help(path.display().to_string());
        }
        item.decorate(move |el, _| {
            el.on_secondary_press(move |s: &mut State, press, _| {
                s.push_overlay_focus(OverlayKind::TabContextMenu, format!("t-{tab_id}"), false);
                s.tab_context_menu = Some(TabContextMenuState {
                    tab_id,
                    x: press.x,
                    y: press.y,
                });
            })
            .on_key(move |s: &mut State, ev, tx| {
                if ev.key == Key::Function(10)
                    && ev.mods.shift
                    && !ev.mods.cmd
                    && !ev.mods.ctrl
                    && !ev.mods.alt
                    && !ev.mods.logo
                {
                    let key = format!("t-{tab_id}");
                    s.open_tab_context_menu_for_anchor(tab_id, key.clone(), key, true, tx);
                    return true;
                }
                false
            })
        })
    });
    let new_tab_sc = s.shortcuts.label(ShortcutAction::NewTab);
    let new_tab_help = if new_tab_sc.is_empty() {
        t.new_tab_action.to_owned()
    } else {
        format!("{} ({new_tab_sc})", t.new_tab_action)
    };
    let new_tab = IconButton::new(&glyphs::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(t.new_tab_action)
        .help(new_tab_help)
        .on_press(State::new_empty_tab)
        .build(k)
        .key("new-tab-button")
        .no_window_drag();
    let tab_actions_help = format!("{} (Shift+F10)", t.tab_context_menu);
    let tab_actions = IconButton::new(&MORE_HORIZONTAL_ICON)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(t.tab_context_menu)
        .help(tab_actions_help)
        .expanded(s.tab_context_menu.is_some())
        .on_press(|s: &mut State, tx: &mut Tx| {
            if s.tab_context_menu.is_some() {
                s.dismiss_tab_context_menu(tx);
            } else {
                let tab_id = s.active_tab().id;
                s.open_tab_context_menu_for_anchor(
                    tab_id,
                    "tab-actions-button".to_owned(),
                    "tab-actions-button".to_owned(),
                    true,
                    tx,
                );
            }
        })
        .build(k)
        .key("tab-actions-button")
        .no_window_drag();
    let trailing_actions = row().gap(4.0).center_y().child(new_tab).child(tab_actions);
    let trailing_width = crate::ui::scaled_width(k, 26.0) * 2.0 + 4.0;
    let can_tear_out = s.tabs.len() > 1 || s.has_other_open_window();
    let tear_spec = can_tear_out.then(|| TearOutSpec {
        lone: s.has_other_open_window(),
        ..TearOutSpec::default()
    });
    let strip = TabStrip::new("tab-strip", TabOrientation::Horizontal)
        .fill(c.page)
        .viewport_width(cx.layout_size("tab-strip").map(|[w, _]| w))
        .overflow(TabOverflow::HORIZONTAL_DEFAULT)
        .active(Some(active_id.as_str()))
        .drag_state(&s.tab_drag, |s: &mut State| &mut s.tab_drag)
        .tear_out(tear_spec)
        .words(tab_words(lang))
        .close_tab_stop(true)
        .hover_none(true)
        .tabs(items)
        .trailing_action(trailing_actions)
        .trailing_width(trailing_width)
        .on_select(|s: &mut State, id, _| s.select_tab_by_id(id))
        .on_close(|s: &mut State, id, tx| {
            if s.request_close_tab_by_id(id) {
                s.capture_overlay_focus(OverlayKind::UnsavedConfirm, tx);
            }
        })
        .on_reorder(|s: &mut State, r, _| s.reorder_tab(r))
        .on_tear_move(handle_tab_tear_move)
        .on_tear_out(handle_tab_tear_out)
        .build_layered(k, overlays);

    let mut titlebar = WindowTitlebar::from_insets(insets)
        .key("tab-bar")
        .height(height)
        .leading_padding(8.0)
        .trailing_padding(8.0)
        .fill(c.page)
        .tabs(strip);
    let opening_indicator = window_opening.then(|| {
        row()
            .key("tab-bar-opening-indicator")
            .role("status")
            .label(t.opening_file)
            .help(t.opening_file)
            .center()
            .w(24.0)
            .h(24.0)
            .no_window_drag()
            .child(
                Loader::new()
                    .size(14.0)
                    .color(c.icon_muted)
                    .paused(cx.is_reduced_motion())
                    .build(k)
                    .a11y_hidden(),
            )
    });
    let update_indicator = updater::update_indicator(s, k, cx.is_reduced_motion());
    let cmd_palette_sc = s.shortcuts.label(ShortcutAction::CommandPalette);
    let cmd_palette_help = if cmd_palette_sc.is_empty() {
        t.shortcut_command_palette.to_owned()
    } else {
        format!("{} ({cmd_palette_sc})", t.shortcut_command_palette)
    };
    let command_palette_button = IconButton::new(&COMMAND_PALETTE_ICON)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .label(t.shortcut_command_palette)
        .help(cmd_palette_help)
        .expanded(s.command_palette.is_some())
        .on_press(|s: &mut State, tx: &mut Tx| {
            if s.command_palette.is_some() {
                s.dismiss_command_palette(tx);
            } else {
                s.open_command_palette(crate::palette::CommandPaletteMode::Commands, tx);
                if s.command_palette.is_some() {
                    s.push_overlay_focus(
                        OverlayKind::CommandPalette,
                        "command-palette-button",
                        true,
                    );
                }
            }
        })
        .build(k)
        .key("command-palette-button")
        .no_window_drag();
    if let Some(open_el) = opening_indicator {
        titlebar = titlebar.trailing(open_el);
    }
    if let Some(upd_el) = update_indicator {
        titlebar = titlebar.trailing(upd_el);
    }
    titlebar = titlebar.trailing(command_palette_button);
    titlebar.build(k).on_layout_tx(|s: &mut State, rect, tx| {
        s.record_tab_bar_rect(rect);
        tx.live_only();
    })
}

pub(crate) fn tab_context_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(menu) = &s.tab_context_menu else {
        return;
    };
    let Some(idx) = s.tabs.iter().position(|t| t.id == menu.tab_id) else {
        return;
    };
    let t = strings(s.appearance.language);
    let only_empty = s.tabs.len() == 1 && s.tabs[0].is_empty();
    let is_document_tab = !s.tabs[idx].is_empty();
    let can_move_left = s.tabs.len() > 1 && idx > 0;
    let can_move_right = s.tabs.len() > 1 && idx + 1 < s.tabs.len();
    let can_move_new_window = s.tabs.len() > 1;
    let has_secondary_pane = s.has_secondary_pane();
    let can_open_to_side = s.tabs.len() > 1 && s.secondary_tab_id != Some(s.tabs[idx].id);
    let can_close = !(only_empty && s.tabs[idx].is_empty());
    let can_close_others = s.tabs.len() > 1;
    let can_close_left = idx > 0;
    let can_close_right = idx + 1 < s.tabs.len();

    let tab_id = s.tabs[idx].id;
    let id_close = s.tabs[idx].key_id();
    let id_others = id_close.clone();
    let id_left = id_close.clone();
    let id_right = id_close.clone();

    let _ = Menu::new("tab-context")
        .label(t.tab_context_menu)
        .at(menu.x, menu.y)
        .min_width(196.0)
        .open(true)
        .modal_secondary_repost(true)
        .on_close_tx(|s: &mut State, tx: &mut Tx| {
            s.dismiss_tab_context_menu(tx);
        })
        .item(
            MenuItem::new(t.move_tab_left)
                .key("tab-ctx-move-left")
                .disabled(!can_move_left)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    if let Some(cur) = s.tabs.iter().position(|tab| tab.id == tab_id)
                        && cur > 0
                    {
                        s.reorder_tab(TabReorder {
                            id: tab_id.to_string(),
                            from: cur,
                            to: cur - 1,
                        });
                    }
                    let fallback = format!("t-{tab_id}");
                    s.restore_overlay_focus(OverlayKind::TabContextMenu, Some(&fallback), tx);
                }),
        )
        .item(
            MenuItem::new(t.move_tab_right)
                .key("tab-ctx-move-right")
                .disabled(!can_move_right)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    if let Some(cur) = s.tabs.iter().position(|tab| tab.id == tab_id)
                        && cur + 1 < s.tabs.len()
                    {
                        s.reorder_tab(TabReorder {
                            id: tab_id.to_string(),
                            from: cur,
                            to: cur + 1,
                        });
                    }
                    let fallback = format!("t-{tab_id}");
                    s.restore_overlay_focus(OverlayKind::TabContextMenu, Some(&fallback), tx);
                }),
        )
        .item(
            MenuItem::new(t.move_tab_new_window)
                .key("tab-ctx-move-new-window")
                .disabled(!can_move_new_window)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    if let Some(cur) = s.tabs.iter().position(|tab| tab.id == tab_id) {
                        let _ = detach_tab_to_new_window(s, cur, None, None, tx);
                    }
                }),
        )
        .item(
            MenuItem::new(t.open_to_side)
                .key("tab-ctx-open-to-side")
                .disabled(!can_open_to_side)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    s.open_tab_to_side(tab_id);
                    let fallback = format!("t-{tab_id}");
                    s.restore_overlay_focus(OverlayKind::TabContextMenu, Some(&fallback), tx);
                }),
        )
        .item(
            MenuItem::new(t.swap_split_panes)
                .key("tab-ctx-swap-split-panes")
                .disabled(!has_secondary_pane)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    s.swap_split_panes();
                    let fallback = format!("t-{tab_id}");
                    s.restore_overlay_focus(OverlayKind::TabContextMenu, Some(&fallback), tx);
                }),
        )
        .item(
            MenuItem::new(t.close_secondary_pane)
                .key("tab-ctx-close-secondary-pane")
                .disabled(!has_secondary_pane)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    s.close_secondary_pane();
                    let fallback = format!("t-{tab_id}");
                    s.restore_overlay_focus(OverlayKind::TabContextMenu, Some(&fallback), tx);
                }),
        )
        .separator()
        .item(
            MenuItem::new(t.print_document)
                .key("tab-ctx-print")
                .disabled(!is_document_tab || s.is_tab_printing(tab_id))
                .on_select(move |s: &mut State| {
                    let _ = request_print_for_tab(s, tab_id);
                }),
        )
        .item(
            MenuItem::new(t.export_html)
                .key("tab-ctx-export-html")
                .disabled(
                    !is_document_tab
                        || s.is_tab_exporting(tab_id, crate::export::ExportFormat::Html),
                )
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    request_export_for_tab(s, tab_id, crate::export::ExportFormat::Html, tx);
                }),
        )
        .item(
            MenuItem::new(t.export_pdf)
                .key("tab-ctx-export-pdf")
                .disabled(
                    !is_document_tab
                        || s.is_tab_exporting(tab_id, crate::export::ExportFormat::Pdf),
                )
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    request_export_for_tab(s, tab_id, crate::export::ExportFormat::Pdf, tx);
                }),
        )
        .separator()
        .item(
            MenuItem::new(t.copy_as_html)
                .key("tab-ctx-copy-html")
                .disabled(!is_document_tab)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    let _ = copy_tab_as_html(s, tab_id, tx);
                }),
        )
        .item(
            MenuItem::new(t.copy_as_markdown)
                .key("tab-ctx-copy-markdown")
                .disabled(!is_document_tab)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    let _ = copy_tab_as_markdown(s, tab_id, tx);
                }),
        )
        .separator()
        .item(
            MenuItem::new(t.close_tab)
                .key("tab-ctx-close")
                .disabled(!can_close)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    if s.request_close_tab_by_id(&id_close) {
                        s.capture_overlay_focus(OverlayKind::UnsavedConfirm, tx);
                    }
                }),
        )
        .separator()
        .item(
            MenuItem::new(t.close_other_tabs)
                .key("tab-ctx-close-others")
                .disabled(!can_close_others)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    if s.request_close_other_tabs(&id_others) {
                        s.capture_overlay_focus(OverlayKind::UnsavedConfirm, tx);
                    }
                }),
        )
        .item(
            MenuItem::new(t.close_left_tabs)
                .key("tab-ctx-close-left")
                .disabled(!can_close_left)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    if s.request_close_tabs_to_left(&id_left) {
                        s.capture_overlay_focus(OverlayKind::UnsavedConfirm, tx);
                    }
                }),
        )
        .item(
            MenuItem::new(t.close_right_tabs)
                .key("tab-ctx-close-right")
                .disabled(!can_close_right)
                .on_select_tx(move |s: &mut State, tx: &mut Tx| {
                    if s.request_close_tabs_to_right(&id_right) {
                        s.capture_overlay_focus(OverlayKind::UnsavedConfirm, tx);
                    }
                }),
        )
        .build(k, overlays);
}

pub(crate) fn settings_button(s: &State, k: &Kit) -> El {
    let t = strings(s.appearance.language);
    let c = &k.c;
    let open = s.settings.is_some();
    let fill = if open {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = control_border(k);
    let mut button = row()
        .key("settings-button")
        .help(t.settings)
        .help_side(Side::Right)
        .pin(Some(10.0), None, None, Some(10.0))
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .child(
            icon(&SETTINGS_ICON, 16.0)
                .color(if open { c.text_base } else { c.icon_muted })
                .a11y_hidden(),
        );
    let help_keys = s.shortcuts.help_keys(ShortcutAction::OpenSettings);
    if !help_keys.is_empty() {
        button = button.help_keys(help_keys);
    }
    accessible_expandable_button(
        button,
        t.settings,
        open,
        true,
        k,
        |s: &mut State, tx: &mut Tx| {
            if s.settings.is_some() {
                s.close_settings(tx);
            } else {
                s.push_overlay_focus(OverlayKind::Settings, "settings-button", true);
                s.open_settings();
            }
        },
    )
}

pub(crate) fn mode_toggle(
    s: &State,
    view_state: EffectiveViewState,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let uses_source = view_state.uses_source_buffer();
    let (help_label, glyph) = if uses_source {
        (t.preview, &PREVIEW_EYE_ICON)
    } else {
        (t.source, &SOURCE_CODE_ICON)
    };
    let fill = if uses_source {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = control_border(k);
    let mut button = row()
        .key("mode-toggle")
        .help(help_label)
        .help_side(Side::Left)
        .pin(None, Some(10.0), Some(14.0), None)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .child(
            icon(glyph, 16.0)
                .color(if uses_source {
                    c.text_base
                } else {
                    c.icon_muted
                })
                .a11y_hidden(),
        );
    let help_keys = s.shortcuts.help_keys(ShortcutAction::ToggleMode);
    if !help_keys.is_empty() {
        button = button.help_keys(help_keys);
    }
    accessible_toggle_button(button, t.source, uses_source, true, k, toggle_document_mode)
}

pub(crate) fn split_toggle(
    s: &State,
    view_state: EffectiveViewState,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let c = &k.c;
    let split_active = view_state.is_split_active();
    let split_paused = view_state.is_split_paused();
    let label = t.split;
    let help_label = if split_paused {
        t.split_paused_tooltip
    } else {
        label
    };
    let fill = if split_active {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = control_border(k);
    let mut button = row()
        .key("split-toggle")
        .help(help_label)
        .help_side(Side::Left)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .child(
            icon(&SPLIT_VIEW_ICON, 16.0)
                .color(if split_active {
                    c.text_base
                } else {
                    c.icon_muted
                })
                .a11y_hidden(),
        );
    if split_paused {
        button = button.description_static(t.split_paused_tooltip).child(
            el().key("split-toggle-paused-dot")
                .pin(None, Some(5.0), Some(5.0), None)
                .size(5.0, 5.0)
                .radius(2.5)
                .fill(c.warning.fg)
                .a11y_hidden(),
        );
    }
    let help_keys = s.shortcuts.help_keys(ShortcutAction::ToggleSplit);
    if !help_keys.is_empty() {
        button = button.help_keys(help_keys);
    }
    accessible_toggle_button(button, label, split_active, true, k, toggle_split_mode)
}

pub(crate) const SPLIT_RATIO_PRESETS: [(f32, &str, u32); 3] = [
    (0.30, "split-ratio-30", 30),
    (0.50, "split-ratio-50", 50),
    (0.70, "split-ratio-70", 70),
];

pub(crate) fn split_ratio_presets(s: &State, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let border = control_border(k);
    let current_ratio = crate::settings::sanitize_split_ratio(s.split_ratio);
    let text_style = TextStyle::new(k.text_size(10.5), 600.0);
    let mut group = col()
        .key("split-ratio-presets")
        .role("group")
        .label(t.split_ratio_presets)
        .align(Align::End)
        .gap(4.0);
    for (ratio, key, pct) in SPLIT_RATIO_PRESETS {
        let active = (current_ratio - ratio).abs() < 0.015;
        let label = i18n::split_ratio_preset_label(lang, pct);
        let fill = if active {
            c.layer_02
        } else {
            k.alpha(c.bg_base, 0.92)
        };
        let button = row()
            .key(key)
            .help(label.clone())
            .help_side(Side::Left)
            .min_w(32.0)
            .min_h(26.0)
            .px(4.0)
            .center()
            .radius(8.0)
            .fill(fill)
            .border(1.0, border)
            .hover(c.hover)
            .press(c.pressed)
            .child(
                text(format!("{pct}%"))
                    .font(text_style)
                    .nowrap()
                    .color(if active { c.text_base } else { c.icon_muted })
                    .a11y_hidden(),
            );
        group = group.child(accessible_toggle_button(
            button,
            label,
            active,
            true,
            k,
            move |s: &mut State, tx: &mut Tx| {
                s.split_drag = None;
                s.split_ratio = crate::settings::sanitize_split_ratio(ratio);
                s.persist_config();
                tx.instant();
            },
        ));
    }
    group
}

struct ModeChipSpec {
    key: &'static str,
    chip_label: &'static str,
    accessible_label: &'static str,
    tooltip: &'static str,
    action: ShortcutAction,
}

fn active_mode_chip(
    s: &State,
    spec: ModeChipSpec,
    k: &Kit,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let c = &k.c;
    let badge = accent_badge_palette(k);
    let border = control_border(k);
    let mut chip = row()
        .key(spec.key)
        .help(spec.tooltip)
        .help_side(Side::Top)
        .min_h(k.text_size(26.0).round().max(26.0))
        .px(10.0)
        .py(4.0)
        .gap(5.0)
        .center()
        .radius(8.0)
        .fill(c.layer_02)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .child(el().size(6.0, 6.0).radius(3.0).fill(badge.fg).a11y_hidden())
        .child(
            text(spec.chip_label)
                .font(k.ty.small)
                .color(c.text_base)
                .a11y_hidden(),
        );
    let help_keys = s.shortcuts.help_keys(spec.action);
    if !help_keys.is_empty() {
        chip = chip.help_keys(help_keys);
    }
    accessible_toggle_button(chip, spec.accessible_label, true, true, k, on_press)
}

pub(crate) fn document_status_cluster(
    s: &State,
    document: &OpenDocument,
    lang: Language,
    k: &Kit,
) -> El {
    let t = strings(lang);
    let mut cluster = row()
        .key("document-status-cluster")
        .pin(Some(14.0), None, Some(14.0), Some(10.0))
        .justify_end()
        .center_y()
        .gap(6.0);
    if s.focus_mode {
        cluster = cluster.child(active_mode_chip(
            s,
            ModeChipSpec {
                key: "focus-mode-chip",
                chip_label: t.focus_mode_chip,
                accessible_label: t.focus_mode,
                tooltip: t.focus_mode_exit_tooltip,
                action: ShortcutAction::ToggleFocusMode,
            },
            k,
            |s: &mut State, tx: &mut Tx| {
                s.set_focus_mode(false);
                tx.instant();
            },
        ));
    }
    if s.typewriter_mode {
        cluster = cluster.child(active_mode_chip(
            s,
            ModeChipSpec {
                key: "typewriter-mode-chip",
                chip_label: t.typewriter_mode_chip,
                accessible_label: t.typewriter_mode,
                tooltip: t.typewriter_mode_exit_tooltip,
                action: ShortcutAction::ToggleTypewriterMode,
            },
            k,
            |s: &mut State, tx: &mut Tx| {
                s.set_typewriter_mode(false, tx);
                tx.instant();
            },
        ));
    }
    status_region(cluster.child(word_count_pill(document, lang, k)))
}

pub(crate) fn word_count_pill(document: &OpenDocument, lang: Language, k: &Kit) -> El {
    let c = &k.c;
    let stats = document.text_stats();
    let minutes = stats.estimated_reading_minutes();
    let compact = i18n::word_count_pill_label(lang, stats.words);
    let details = i18n::word_count_details(lang, stats.words, stats.chars, minutes);
    let fill = k.alpha(c.bg_base, 0.92);
    let border = control_border(k);
    let pill = row()
        .key("word-count-pill")
        .label(details.clone())
        .help(details)
        .help_side(Side::Left)
        .min_h(k.text_size(26.0).round().max(26.0))
        .px(10.0)
        .py(4.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .focusable(true)
        .hit()
        .child(
            text(compact)
                .font(k.ty.small)
                .color(c.text_muted)
                .a11y_hidden(),
        );
    status_region(k.focus_ring(pill, 2.0, 2.0))
}

struct RailButtonSpec {
    key: &'static str,
    label: Cow<'static, str>,
    action: ShortcutAction,
    glyph: &'static rune::Icon,
    glyph_size: f32,
    active: bool,
    expandable: bool,
    enabled: bool,
    busy: bool,
    attention_dot: bool,
    reduced_motion: bool,
}

fn rail_icon_button(
    s: &State,
    spec: RailButtonSpec,
    k: &Kit,
    on_press: impl Fn(&mut State, &mut rune::Tx) + 'static,
) -> El {
    let c = &k.c;
    let fill = if spec.active {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = control_border(k);
    let icon_color = if !spec.enabled {
        c.text_faint
    } else if spec.active {
        c.text_base
    } else {
        c.icon_muted
    };
    let visual = if spec.busy {
        Loader::new()
            .size(14.0)
            .color(c.icon_muted)
            .paused(spec.reduced_motion)
            .build(k)
            .a11y_hidden()
    } else {
        icon(spec.glyph, spec.glyph_size)
            .color(icon_color)
            .a11y_hidden()
    };
    let mut button = row()
        .key(spec.key)
        .help(spec.label.clone())
        .help_side(Side::Left)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .child(visual);
    if spec.attention_dot && !spec.busy {
        button = button.child(
            el().key(format!("{}-dirty-dot", spec.key))
                .pin(None, Some(5.0), Some(5.0), None)
                .size(5.0, 5.0)
                .radius(2.5)
                .fill(c.warning.fg)
                .a11y_hidden(),
        );
    }
    let help_keys = s.shortcuts.help_keys(spec.action);
    if !help_keys.is_empty() {
        button = button.help_keys(help_keys);
    }
    if spec.enabled {
        button = button.hover(c.hover).press(c.pressed);
    }
    if spec.expandable {
        accessible_expandable_button(button, spec.label, spec.active, spec.enabled, k, on_press)
    } else {
        accessible_button(button, spec.label, spec.enabled, k, on_press)
    }
}

pub(crate) fn document_action_rail(
    s: &State,
    document: &OpenDocument,
    view_state: EffectiveViewState,
    lang: Language,
    k: &Kit,
    reduced_motion: bool,
) -> El {
    let t = strings(lang);
    let tab_id = s.active_tab().id;
    let find_active = document.find_replace.open;
    let dirty = document.is_dirty();
    let saving = s.is_tab_saving(tab_id);
    let reloading = s.is_tab_reloading(tab_id);
    let exporting_html = s.is_tab_exporting(tab_id, crate::export::ExportFormat::Html);
    let exporting_pdf = s.is_tab_exporting(tab_id, crate::export::ExportFormat::Pdf);
    let printing = s.is_tab_printing(tab_id);
    let can_reload = document.path().is_some() && !reloading;

    let find_btn = rail_icon_button(
        s,
        RailButtonSpec {
            key: "action-find",
            label: Cow::Borrowed(t.shortcut_find),
            action: ShortcutAction::Find,
            glyph: &glyphs::SEARCH,
            glyph_size: 15.0,
            active: find_active,
            expandable: true,
            enabled: true,
            busy: false,
            attention_dot: false,
            reduced_motion,
        },
        k,
        |s: &mut State, tx| {
            if s.active_document()
                .is_some_and(OpenDocument::find_replace_open)
            {
                s.close_find_replace(tx);
            } else {
                if let Some(doc) = s.active_document_mut() {
                    doc.find_replace.replace_open = false;
                }
                s.open_find_replace(false, Some(("action-find", true)), tx);
            }
        },
    );

    let save_btn = rail_icon_button(
        s,
        RailButtonSpec {
            key: "action-save",
            label: if saving {
                Cow::Borrowed(t.saving_file)
            } else if dirty {
                Cow::Owned(i18n::save_unsaved_label(lang))
            } else {
                Cow::Borrowed(t.shortcut_save)
            },
            action: ShortcutAction::Save,
            glyph: &SAVE_ICON,
            glyph_size: 16.0,
            active: dirty && !saving,
            expandable: false,
            enabled: !saving,
            busy: saving,
            attention_dot: dirty && !saving,
            reduced_motion,
        },
        k,
        |s: &mut State, tx| {
            save_active_document(s, tx);
        },
    );

    let reload_btn = rail_icon_button(
        s,
        RailButtonSpec {
            key: "action-reload",
            label: Cow::Borrowed(if reloading {
                t.reloading_file
            } else {
                t.shortcut_reload
            }),
            action: ShortcutAction::Reload,
            glyph: &REFRESH_ICON,
            glyph_size: 16.0,
            active: false,
            expandable: false,
            enabled: can_reload,
            busy: reloading,
            attention_dot: false,
            reduced_motion,
        },
        k,
        |s: &mut State, tx| {
            request_reload_active_document(s, tx);
        },
    );

    let export_html_btn = rail_icon_button(
        s,
        RailButtonSpec {
            key: "action-export-html",
            label: Cow::Borrowed(if exporting_html {
                t.exporting_html
            } else {
                t.export_html
            }),
            action: ShortcutAction::ExportHtml,
            glyph: &EXPORT_HTML_ICON,
            glyph_size: 16.0,
            active: false,
            expandable: false,
            enabled: !exporting_html,
            busy: exporting_html,
            attention_dot: false,
            reduced_motion,
        },
        k,
        |s: &mut State, tx| {
            request_export_active_document(s, crate::export::ExportFormat::Html, tx);
        },
    );

    let export_pdf_btn = rail_icon_button(
        s,
        RailButtonSpec {
            key: "action-export-pdf",
            label: Cow::Borrowed(if exporting_pdf {
                t.exporting_pdf
            } else {
                t.export_pdf
            }),
            action: ShortcutAction::ExportPdf,
            glyph: &EXPORT_PDF_ICON,
            glyph_size: 16.0,
            active: false,
            expandable: false,
            enabled: !exporting_pdf,
            busy: exporting_pdf,
            attention_dot: false,
            reduced_motion,
        },
        k,
        |s: &mut State, tx| {
            request_export_active_document(s, crate::export::ExportFormat::Pdf, tx);
        },
    );

    let print_btn = rail_icon_button(
        s,
        RailButtonSpec {
            key: "action-print",
            label: Cow::Borrowed(if printing {
                t.printing_document
            } else {
                t.print_document
            }),
            action: ShortcutAction::Print,
            glyph: &PRINT_ICON,
            glyph_size: 16.0,
            active: false,
            expandable: false,
            enabled: !printing,
            busy: printing,
            attention_dot: false,
            reduced_motion,
        },
        k,
        |s: &mut State, _| {
            let _ = request_print_active_document(s);
        },
    );

    let mut rail = col()
        .key("document-action-rail")
        .pin(None, Some(48.0), Some(14.0), None)
        .align(Align::End)
        .gap(6.0);
    if !s.has_secondary_pane() {
        rail = rail.child(split_toggle(s, view_state, lang, k));
        if view_state.is_split_active() {
            rail = rail.child(split_ratio_presets(s, lang, k));
        }
    }
    rail.child(find_btn)
        .child(save_btn)
        .child(reload_btn)
        .child(export_html_btn)
        .child(export_pdf_btn)
        .child(print_btn)
}

pub(crate) fn outline_toggle(s: &State, lang: Language, k: &Kit) -> El {
    let t = strings(lang);
    let c = &k.c;
    let open = s.sidebar_open;
    let fill = if open {
        c.layer_02
    } else {
        k.alpha(c.bg_base, 0.92)
    };
    let border = control_border(k);
    let mut button = row()
        .key("outline-toggle")
        .help(t.shortcut_toggle_sidebar)
        .help_side(Side::Right)
        .absolute(10.0, 10.0)
        .w(32.0)
        .h(32.0)
        .center()
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
        .hover(c.hover)
        .press(c.pressed)
        .child(
            icon(&OUTLINE_ICON, 16.0)
                .color(if open { c.text_base } else { c.icon_muted })
                .a11y_hidden(),
        );
    let help_keys = s.shortcuts.help_keys(ShortcutAction::ToggleSidebar);
    if !help_keys.is_empty() {
        button = button.help_keys(help_keys);
    }
    accessible_expandable_button(
        button,
        t.shortcut_toggle_sidebar,
        open,
        true,
        k,
        |s: &mut State| {
            s.toggle_sidebar();
        },
    )
}
