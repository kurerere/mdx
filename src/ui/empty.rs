use crate::app::*;
use crate::i18n::{recent_folder_label, starter_template_label, strings};
use crate::shortcuts::ShortcutAction;
use crate::templates::StarterTemplate;
use crate::ui::*;
use rune::{
    Color, Cursor, El, Icon, IntoPressHandler, ScrollSpec, TextStyle, col, el, icon, row, text,
};
use rune_kit::{Kit, Loader, ScrollBar, glyphs};

pub(crate) fn empty_surface_tokens(k: &Kit) -> (Color, Color, Color) {
    let hairline = control_border(k);
    let btn_bg = if k.dark { k.c.layer_01 } else { k.c.bg_base };
    let hover_border = control_border_strong(k);
    (hairline, btn_bg, hover_border)
}

pub(crate) struct EmptyPrimaryTokens {
    pub(crate) fill: Color,
    pub(crate) hover: Color,
    pub(crate) pressed: Color,
    pub(crate) ink: Color,
    pub(crate) icon: Color,
    pub(crate) kbd_fill: Color,
    pub(crate) kbd_border: Color,
    pub(crate) kbd_ink: Color,
}

pub(crate) fn empty_primary_tokens(k: &Kit) -> EmptyPrimaryTokens {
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

pub(crate) fn empty_shortcut_badge(
    shortcut: String,
    fill: Color,
    border: Color,
    ink: Color,
    k: &Kit,
) -> El {
    row()
        .min_h(k.text_size(20.0).round())
        .px(5.0)
        .py(2.0)
        .center()
        .radius(4.0)
        .fill(fill)
        .border(0.5, border)
        .a11y_hidden()
        .child(
            text(shortcut)
                .font(k.text(TextStyle::new(11.0, 500.0).lh(12.0)))
                .color(ink),
        )
}

pub(crate) fn empty_secondary_button<M>(
    k: &Kit,
    key: &str,
    glyph: &'static Icon,
    label: &str,
    shortcut_text: Option<String>,
    on_press: impl IntoPressHandler<M>,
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
        .min_h(k.text_size(38.0).round())
        .px(14.0)
        .py(6.0)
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
            k,
        ));
    }
    k.focus_ring(btn, 2.0, 2.0)
}

pub(crate) fn empty_state(s: &State, k: &Kit, reduced_motion: bool) -> El {
    let t = strings(s.appearance.language);
    let c = &k.c;

    let primary = empty_primary_tokens(k);
    let open_shortcut = s.shortcuts.label(ShortcutAction::OpenFile);
    let mut open_btn = row()
        .key("open-button")
        .role("button")
        .label(t.open_file)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .w_full()
        .min_h(k.text_size(40.0).round())
        .px(14.0)
        .py(6.0)
        .center_y()
        .justify_between()
        .gap(8.0)
        .radius(8.0)
        .fill(primary.fill)
        .hover(primary.hover)
        .press(primary.pressed)
        .on_press(request_open_file)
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
        );
    if !open_shortcut.is_empty() {
        open_btn = open_btn
            .shortcut_hint(open_shortcut.clone())
            .child(empty_shortcut_badge(
                open_shortcut,
                primary.kbd_fill,
                primary.kbd_border,
                primary.kbd_ink,
                k,
            ));
    }
    let open_btn = k.focus_ring(open_btn, 2.0, 2.0);

    let open_folder_shortcut = s.shortcuts.label(ShortcutAction::OpenFolder);
    let open_folder_btn = empty_secondary_button(
        k,
        "open-folder-button",
        &glyphs::FOLDER,
        t.open_folder,
        (!open_folder_shortcut.is_empty()).then_some(open_folder_shortcut),
        request_open_folder,
    );

    let new_shortcut = s.shortcuts.label(ShortcutAction::NewDocument);
    let new_btn = empty_secondary_button(
        k,
        "new-document",
        &glyphs::PLUS,
        t.new_document,
        (!new_shortcut.is_empty()).then_some(new_shortcut),
        open_blank_document,
    );

    let action_group = col()
        .key("empty-actions")
        .w(scaled_width(k, 260.0))
        .gap(8.0)
        .child(open_btn)
        .child(open_folder_btn)
        .child(new_btn);

    let hero_logo = row()
        .key("empty-logo")
        .w(96.0)
        .h(96.0)
        .center()
        .a11y_hidden()
        .child(icon(&MARKDOWN_MARK, 96.0).color(c.text_base));

    let mut hero_group = col()
        .key("empty-hero")
        .items_center()
        .gap(28.0)
        .child(hero_logo)
        .child(action_group);
    if s.is_current_window_opening() {
        hero_group = hero_group.child(
            row()
                .key("empty-loading-indicator")
                .role("status")
                .label(t.opening_file)
                .center_y()
                .gap(8.0)
                .px(12.0)
                .py(6.0)
                .radius(999.0)
                .fill(k.alpha(c.text_base, if k.dark { 0.08 } else { 0.045 }))
                .child(
                    Loader::new()
                        .size(14.0)
                        .color(c.icon_muted)
                        .paused(reduced_motion)
                        .build(k)
                        .a11y_hidden(),
                )
                .child(
                    text(t.opening_file)
                        .font(k.ty.small_medium)
                        .color(c.text_muted)
                        .a11y_hidden(),
                ),
        );
    }

    let top_spacer = el().w_full().h(0.0).grow(1.0).min_h(24.0).max_h(96.0);
    let mut bottom_slot = col()
        .w_full()
        .grow(1.18)
        .min_h(24.0)
        .items_center()
        .px(24.0);

    if !s.recent.is_empty() {
        let mut recent_list = col()
            .key("recent-files")
            .w_full()
            .max_w(scaled_width(k, 320.0))
            .pt(24.0)
            .pb(0.0)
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
            let accessible_label =
                crate::i18n::recent_file_label(s.appearance.language, &name, parent.as_deref());
            let target = path.clone();
            let mut item_row =
                scaled_row_height(row().key(format!("recent-{index}")).w_full(), k, 34.0, 4.0)
                    .px(8.0)
                    .center_y()
                    .justify_between()
                    .gap(12.0)
                    .radius(6.0)
                    .hover(c.hover)
                    .press(c.pressed)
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
                        .max_w(scaled_width(k, 140.0))
                        .truncate()
                        .a11y_hidden(),
                );
            }
            recent_list = recent_list.child(crate::ui::accessible_button(
                item_row,
                accessible_label,
                true,
                k,
                move |s: &mut State| load_file(s, &target),
            ));
        }
        bottom_slot = bottom_slot.child(recent_list);
    }

    if !s.recent_folders.is_empty() {
        let mut recent_folders_list = col()
            .key("recent-folders")
            .w_full()
            .max_w(scaled_width(k, 320.0))
            .pt(if s.recent.is_empty() { 24.0 } else { 14.0 })
            .pb(0.0)
            .gap(6.0)
            .child(horizontal_rule(k))
            .child(
                row().w_full().pt(6.0).px(8.0).child(
                    text(t.recent_folders)
                        .font(k.ty.small_medium)
                        .color(c.text_faint),
                ),
            );
        for (index, path) in s.recent_folders.iter().enumerate() {
            let name = file_name(path);
            let parent = parent_name(path);
            let accessible_label =
                recent_folder_label(s.appearance.language, &name, parent.as_deref());
            let target = path.clone();
            let mut item_row = scaled_row_height(
                row().key(format!("recent-folder-{index}")).w_full(),
                k,
                34.0,
                4.0,
            )
            .px(8.0)
            .center_y()
            .justify_between()
            .gap(12.0)
            .radius(6.0)
            .hover(c.hover)
            .press(c.pressed)
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .center_y()
                    .gap(8.0)
                    .a11y_hidden()
                    .child(icon(&glyphs::FOLDER, 14.0).color(c.icon_muted))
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
                        .max_w(scaled_width(k, 140.0))
                        .truncate()
                        .a11y_hidden(),
                );
            }
            recent_folders_list = recent_folders_list.child(crate::ui::accessible_button(
                item_row,
                accessible_label,
                true,
                k,
                move |s: &mut State| {
                    s.open_recent_folder(&target);
                },
            ));
        }
        bottom_slot = bottom_slot.child(recent_folders_list);
    }

    let (hairline, soft_surface, hover_border) = empty_surface_tokens(k);
    let mut template_grid = col().w_full().gap(6.0);
    for pair in StarterTemplate::ALL.chunks(2) {
        let mut grid_row = row().w_full().gap(6.0);
        for &tmpl in pair {
            let title = tmpl.title(s.appearance.language);
            let desc = tmpl.description(s.appearance.language);
            let accessible_label = starter_template_label(s.appearance.language, title, desc);
            let card = col()
                .key(format!("starter-template-{}", tmpl.id()))
                .grow(1.0)
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .gap(2.0)
                .radius(8.0)
                .fill(soft_surface)
                .border(1.0, hairline)
                .hover(c.hover)
                .press(c.pressed)
                .hover_border(hover_border)
                .press_border(hover_border)
                .help(desc)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(6.0)
                        .min_w(0.0)
                        .a11y_hidden()
                        .child(icon(&glyphs::FILE_TEXT, 13.0).color(c.icon_muted))
                        .child(
                            text(title)
                                .font(k.ty.ui_compact)
                                .color(c.text_base)
                                .truncate(),
                        ),
                )
                .child(
                    text(desc)
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate()
                        .a11y_hidden(),
                );
            grid_row = grid_row.child(crate::ui::accessible_button(
                card,
                accessible_label,
                true,
                k,
                move |s: &mut State| open_template_document(s, tmpl),
            ));
        }
        template_grid = template_grid.child(grid_row);
    }
    let templates_section = col()
        .key("starter-templates")
        .w_full()
        .max_w(scaled_width(k, 320.0))
        .pt(if s.recent.is_empty() && s.recent_folders.is_empty() {
            24.0
        } else {
            14.0
        })
        .pb(24.0)
        .gap(8.0)
        .child(horizontal_rule(k))
        .child(
            row().w_full().pt(4.0).px(8.0).child(
                text(t.starter_templates)
                    .font(k.ty.small_medium)
                    .color(c.text_faint),
            ),
        )
        .child(template_grid);
    bottom_slot = bottom_slot.child(templates_section);

    let foreground = col()
        .w_full()
        .items_center()
        .child(top_spacer)
        .child(hero_group)
        .child(bottom_slot);

    col()
        .key("empty-state")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(c.page)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(foreground)
        .scroll_bar(k)
}
