use rune::{Align, El, Icon, ScrollSpec, Side, Tx, col, el, icon, row, text};
use rune_kit::{Kit, ScrollBar};

use crate::State;
use crate::app::OverlayKind;
use crate::i18n::{Language, strings};
use crate::rich_md::{AlertKind, EditorBlock, RichBlockKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlashCommand {
    Heading1,
    Heading2,
    Heading3,
    Paragraph,
    BulletList,
    OrderedList,
    TaskList,
    Quote,
    AlertNote,
    AlertTip,
    AlertImportant,
    AlertWarning,
    AlertCaution,
    CodeBlock,
    Mermaid,
    MathBlock,
    Frontmatter,
    Table,
    Rule,
    Toc,
}

const ALL_COMMANDS: &[SlashCommand] = &[
    SlashCommand::Heading1,
    SlashCommand::Heading2,
    SlashCommand::Heading3,
    SlashCommand::Paragraph,
    SlashCommand::BulletList,
    SlashCommand::OrderedList,
    SlashCommand::TaskList,
    SlashCommand::Quote,
    SlashCommand::AlertNote,
    SlashCommand::AlertTip,
    SlashCommand::AlertImportant,
    SlashCommand::AlertWarning,
    SlashCommand::AlertCaution,
    SlashCommand::CodeBlock,
    SlashCommand::Mermaid,
    SlashCommand::MathBlock,
    SlashCommand::Frontmatter,
    SlashCommand::Table,
    SlashCommand::Rule,
    SlashCommand::Toc,
];

impl SlashCommand {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Heading1 => "h1",
            Self::Heading2 => "h2",
            Self::Heading3 => "h3",
            Self::Paragraph => "text",
            Self::BulletList => "bullet",
            Self::OrderedList => "numbered",
            Self::TaskList => "todo",
            Self::Quote => "quote",
            Self::AlertNote => "alert-note",
            Self::AlertTip => "alert-tip",
            Self::AlertImportant => "alert-important",
            Self::AlertWarning => "alert-warning",
            Self::AlertCaution => "alert-caution",
            Self::CodeBlock => "code",
            Self::Mermaid => "mermaid",
            Self::MathBlock => "math",
            Self::Frontmatter => "frontmatter",
            Self::Table => "table",
            Self::Rule => "rule",
            Self::Toc => "toc",
        }
    }

    pub(crate) fn label(self, lang: Language) -> &'static str {
        let t = strings(lang);
        match self {
            Self::Heading1 => t.slash_heading1,
            Self::Heading2 => t.slash_heading2,
            Self::Heading3 => t.slash_heading3,
            Self::Paragraph => t.slash_paragraph,
            Self::BulletList => t.slash_bullet_list,
            Self::OrderedList => t.slash_ordered_list,
            Self::TaskList => t.slash_task_list,
            Self::Quote => t.slash_quote,
            Self::AlertNote => t.slash_alert_note,
            Self::AlertTip => t.slash_alert_tip,
            Self::AlertImportant => t.slash_alert_important,
            Self::AlertWarning => t.slash_alert_warning,
            Self::AlertCaution => t.slash_alert_caution,
            Self::CodeBlock => t.slash_code_block,
            Self::Mermaid => t.slash_mermaid,
            Self::MathBlock => t.slash_math_block,
            Self::Frontmatter => t.slash_frontmatter,
            Self::Table => t.slash_table,
            Self::Rule => t.slash_rule,
            Self::Toc => t.slash_toc,
        }
    }

    pub(crate) fn badge(self) -> &'static str {
        match self {
            Self::Heading1 => "H1",
            Self::Heading2 => "H2",
            Self::Heading3 => "H3",
            Self::Paragraph => "T",
            Self::BulletList => "•",
            Self::OrderedList => "1.",
            Self::TaskList => "☑",
            Self::Quote => "❝",
            Self::AlertNote => AlertKind::Note.badge(),
            Self::AlertTip => AlertKind::Tip.badge(),
            Self::AlertImportant => AlertKind::Important.badge(),
            Self::AlertWarning => AlertKind::Warning.badge(),
            Self::AlertCaution => AlertKind::Caution.badge(),
            Self::CodeBlock => "</>",
            Self::Mermaid => "◇",
            Self::MathBlock => "∑",
            Self::Frontmatter => "YAML",
            Self::Table => "⊞",
            Self::Rule => "—",
            Self::Toc => "TOC",
        }
    }

    pub(crate) fn hint(self) -> &'static str {
        match self {
            Self::Heading1 => "#",
            Self::Heading2 => "##",
            Self::Heading3 => "###",
            Self::Paragraph => "",
            Self::BulletList => "-",
            Self::OrderedList => "1.",
            Self::TaskList => "- [ ]",
            Self::Quote => ">",
            Self::AlertNote => "> [!NOTE]",
            Self::AlertTip => "> [!TIP]",
            Self::AlertImportant => "> [!IMPORTANT]",
            Self::AlertWarning => "> [!WARNING]",
            Self::AlertCaution => "> [!CAUTION]",
            Self::CodeBlock => "```",
            Self::Mermaid => "```mermaid",
            Self::MathBlock => "$$",
            Self::Frontmatter => "---",
            Self::Table => "| |",
            Self::Rule => "---",
            Self::Toc => "[TOC]",
        }
    }

    fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Heading1 => &["h1", "heading1", "title", "biaoti", "bt1"],
            Self::Heading2 => &["h2", "heading2", "subtitle", "biaoti2", "bt2"],
            Self::Heading3 => &["h3", "heading3", "biaoti3", "bt3"],
            Self::Paragraph => &["p", "text", "para", "paragraph", "zhengwen"],
            Self::BulletList => &["ul", "list", "bullet", "wuxuliebiao"],
            Self::OrderedList => &["ol", "numbered", "ordered", "youxuliebiao"],
            Self::TaskList => &["todo", "task", "check", "checkbox", "daiban"],
            Self::Quote => &["quote", "blockquote", "yinyong"],
            Self::AlertNote => &["note", "alert", "callout", "info", "zhuyi", "beizhu"],
            Self::AlertTip => &["tip", "alert", "callout", "hint", "tishi", "jianyi"],
            Self::AlertImportant => &["important", "alert", "callout", "zhongyao"],
            Self::AlertWarning => &["warning", "warn", "alert", "callout", "jinggao"],
            Self::AlertCaution => &[
                "caution", "danger", "alert", "callout", "xiaoxin", "weixian",
            ],
            Self::CodeBlock => &["code", "fence", "daima"],
            Self::Mermaid => &[
                "mermaid",
                "mmd",
                "diagram",
                "flowchart",
                "chart",
                "tubiao",
                "liuchengtu",
            ],
            Self::MathBlock => &[
                "math", "latex", "tex", "equation", "formula", "shuxue", "gongshi",
            ],
            Self::Frontmatter => &["frontmatter", "yaml", "meta", "metadata", "yuanshuju"],
            Self::Table => &["table", "biaoge"],
            Self::Rule => &["hr", "rule", "divider", "line", "fengexian"],
            Self::Toc => &[
                "toc",
                "contents",
                "tableofcontents",
                "outline",
                "mulu",
                "dagang",
            ],
        }
    }

    pub(crate) fn matches(self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        self.label(Language::Zh).to_ascii_lowercase().contains(&q)
            || self.label(Language::En).to_ascii_lowercase().contains(&q)
            || self.hint().to_ascii_lowercase().contains(&q)
            || self.aliases().iter().any(|a| a.contains(&q))
    }
}

pub(crate) fn filter_commands(query: &str) -> Vec<SlashCommand> {
    ALL_COMMANDS
        .iter()
        .copied()
        .filter(|cmd| cmd.matches(query))
        .collect()
}

pub(crate) fn active_slash_query(block: &EditorBlock, dismissed_id: Option<u64>) -> Option<&str> {
    let EditorBlock::Rich {
        id,
        kind: RichBlockKind::Paragraph,
        edit,
    } = block
    else {
        return None;
    };
    if dismissed_id == Some(*id) || edit.anchor != edit.focus {
        return None;
    }
    let rest = edit.text.strip_prefix('/')?;
    if rest.contains('\n')
        || rest.contains('/')
        || rest.chars().next().is_some_and(char::is_whitespace)
    {
        return None;
    }
    Some(rest)
}

pub(crate) fn slash_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    let Some(focused_id) = doc.focused_block else {
        return;
    };
    let Some(query) = doc
        .blocks
        .with_block_by_id(focused_id, doc.focused_block, |block| {
            active_slash_query(block, doc.slash_dismissed_block).map(str::to_owned)
        })
        .flatten()
    else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });
    let commands = filter_commands(&query);
    let commands_len = commands.len();
    let selected = if commands.is_empty() {
        0
    } else {
        doc.slash_selected.min(commands.len() - 1)
    };

    let mut list = col().w_full().padding(4.0).gap(2.0);
    if commands.is_empty() {
        list = list.child(crate::ui::status_region(
            row()
                .key("slash-empty-status")
                .label(t.no_matching_commands)
                .w_full()
                .px(10.0)
                .py(8.0)
                .child(
                    text(t.no_matching_commands)
                        .font(k.ty.ui_compact)
                        .color(c.text_faint),
                ),
        ));
    } else {
        for (idx, cmd) in commands.into_iter().enumerate() {
            let cmd_label = cmd.label(lang);
            let active_row = idx == selected;
            let row_bg = if active_row {
                c.layer_02
            } else {
                rune::Color::TRANSPARENT
            };
            let badge_bg = k.alpha(c.text_base, if k.dark { 0.08 } else { 0.05 });
            let mut item = crate::ui::scaled_row_height(
                row().key(format!("slash-item-{}", cmd.id())).w_full(),
                k,
                34.0,
                4.0,
            )
            .px(8.0)
            .center_y()
            .justify_between()
            .radius(6.0)
            .fill(row_bg)
            .hover(c.hover)
            .press(c.pressed)
            .child(
                row()
                    .center_y()
                    .gap(8.0)
                    .a11y_hidden()
                    .child(
                        row()
                            .min_w(k.text_size(24.0).round())
                            .min_h(k.text_size(22.0).round())
                            .px(4.0)
                            .py(2.0)
                            .center()
                            .radius(5.0)
                            .fill(badge_bg)
                            .child(
                                text(cmd.badge())
                                    .font(crate::ui::scaled_text_style(k, 11.0, 600.0, 14.0))
                                    .color(c.text_muted),
                            ),
                    )
                    .child(text(cmd_label).font(k.ty.ui_compact).color(c.text_base)),
            );
            if !cmd.hint().is_empty() {
                item = item.child(
                    text(cmd.hint())
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .a11y_hidden(),
                );
            }
            let item = crate::ui::accessible_listbox_option(
                item,
                cmd_label,
                active_row,
                true,
                k,
                move |s: &mut State, tx: &mut Tx| {
                    let lang = s.appearance.language;
                    if let Some(doc) = s.active_document_mut() {
                        doc.apply_slash_command(focused_id, cmd, lang, tx);
                    }
                },
            );
            list = list.child(item);
        }
    }

    let scroll_list = col()
        .key("slash-menu-scroll")
        .w_full()
        .max_h(400.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .scroll_bar(k);

    let mut menu = crate::ui::accessible_listbox(
        col()
            .key("slash-menu")
            .w(crate::ui::scaled_width(k, 244.0))
            .radius(10.0)
            .fill(c.bg_base)
            .border(1.0, hairline)
            .clip_rounded(10.0)
            .child(scroll_list),
        t.slash_menu_label,
    );
    if commands_len > 0 {
        let count_msg = crate::i18n::slash_result_count(lang, commands_len);
        menu = menu.child(crate::ui::status_region(
            row()
                .key("slash-status")
                .label(count_msg.clone())
                .w_full()
                .px(10.0)
                .py(4.0)
                .child(text(count_msg).font(k.ty.small).color(c.text_faint)),
        ));
    }
    let menu = k.elevate(menu, &k.elevation.overlay).anchored_fit(
        format!("rich-block-{focused_id}"),
        Side::Bottom,
        Align::Start,
        6.0,
    );
    overlays.push(menu);
}

fn convert_choice_label(id_suffix: &str, lang: Language) -> &'static str {
    let t = strings(lang);
    match id_suffix {
        "para" => t.convert_paragraph,
        "h1" => t.slash_heading1,
        "h2" => t.slash_heading2,
        "h3" => t.slash_heading3,
        "bullet" => t.slash_bullet_list,
        "numbered" => t.slash_ordered_list,
        "task" => t.convert_task,
        "quote" => t.convert_quote,
        _ => t.convert_paragraph,
    }
}

static ICON_MOVE_UP: Icon = Icon {
    name: "mdx-menu-up",
    view: 16.0,
    body: r#"<path d="M8 12.5V3.5M4.5 7L8 3.5L11.5 7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_MOVE_DOWN: Icon = Icon {
    name: "mdx-menu-down",
    view: 16.0,
    body: r#"<path d="M8 3.5V12.5M4.5 9L8 12.5L11.5 9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_COPY: Icon = Icon {
    name: "mdx-menu-copy",
    view: 16.0,
    body: r#"<rect x="6" y="6" width="7.5" height="7.5" rx="1.5" stroke="currentColor" stroke-width="1.4"/><path d="M10 4H4.5C3.67 4 3 4.67 3 5.5V11" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

static ICON_DUPLICATE: Icon = Icon {
    name: "mdx-menu-duplicate",
    view: 16.0,
    body: r#"<rect x="5.5" y="5.5" width="7.5" height="7.5" rx="1.5" stroke="currentColor" stroke-width="1.4"/><path d="M10.5 5.5V4C10.5 3.17 9.83 2.5 9 2.5H4C3.17 2.5 2.5 3.17 2.5 4V9C2.5 9.83 3.17 10.5 4 10.5H5.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

static ICON_TRASH: Icon = Icon {
    name: "mdx-menu-trash",
    view: 16.0,
    body: r#"<path d="M3 4.5H13M6 4.5V3C6 2.72 6.22 2.5 6.5 2.5H9.5C9.78 2.5 10 2.72 10 3V4.5M5 4.5L5.5 12.5C5.53 13.06 5.99 13.5 6.55 13.5H9.45C10.01 13.5 10.47 13.06 10.5 12.5L11 4.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

const CONVERT_CHOICES: &[(&str, &str, RichBlockKind)] = &[
    ("para", "T", RichBlockKind::Paragraph),
    ("h1", "H1", RichBlockKind::Heading(1)),
    ("h2", "H2", RichBlockKind::Heading(2)),
    ("h3", "H3", RichBlockKind::Heading(3)),
    (
        "bullet",
        "•",
        RichBlockKind::Bullet {
            level: 0,
            heading: None,
        },
    ),
    (
        "numbered",
        "1.",
        RichBlockKind::Numbered {
            level: 0,
            heading: None,
        },
    ),
    (
        "task",
        "☑",
        RichBlockKind::Task {
            level: 0,
            checked: false,
        },
    ),
    (
        "quote",
        "❝",
        RichBlockKind::Quote {
            heading: None,
            alert: None,
        },
    ),
];

pub(crate) fn block_menu_overlay(s: &State, k: &Kit, overlays: &mut Vec<El>) {
    let Some(doc) = s.active_document() else {
        return;
    };
    let Some(idx) = doc.block_menu else {
        return;
    };
    let count = doc.blocks.len();
    let Some((block_id, rich_kind)) = doc.blocks.with_block(idx, doc.focused_block, |block| {
        let rich_kind = match block {
            EditorBlock::Rich { kind, .. } => Some(*kind),
            _ => None,
        };
        (block.id(), rich_kind)
    }) else {
        return;
    };

    let lang = s.appearance.language;
    let t = strings(lang);
    let c = &k.c;
    let hairline = k.alpha(c.text_base, if k.dark { 0.16 } else { 0.10 });

    type BlockActionCallback = Box<dyn Fn(&mut State, &mut rune::Tx) + 'static>;
    let action_row = |key: &'static str,
                      label: &'static str,
                      glyph: &'static Icon,
                      danger: bool,
                      on_press: BlockActionCallback| {
        let fg = if danger { c.danger.fg } else { c.text_base };
        let ic = if danger { c.danger.fg } else { c.icon_muted };
        crate::ui::accessible_button(
            crate::ui::scaled_row_height(row().key(key).w_full(), k, 28.0, 3.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .hover(c.hover)
                .press(c.pressed)
                .child(icon(glyph, 14.0).color(ic).a11y_hidden())
                .child(text(label).font(k.ty.ui_compact).color(fg).a11y_hidden()),
            label,
            true,
            k,
            move |s: &mut State, tx: &mut Tx| on_press(s, tx),
        )
    };

    let focus_rich_at =
        |doc: &mut crate::OpenDocument, target_idx: usize, tx: &mut rune::Tx| -> bool {
            if let Some(target_id) = doc.blocks.id_at(target_idx)
                && doc.blocks.is_rich_at(target_idx)
            {
                doc.focus_rich_block(target_id, Some(0));
                tx.focus(format!("rich-block-{target_id}"), false);
                return true;
            }
            false
        };

    let mut items = col().w_full().padding(4.0).gap(1.0);
    if let Some(cur_kind) = rich_kind {
        let make_chip =
            |id_suffix: &'static str, badge: &'static str, target_kind: RichBlockKind| {
                let label = convert_choice_label(id_suffix, lang);
                let active = cur_kind.same_family(target_kind);
                crate::ui::accessible_option_button(
                    crate::ui::scaled_row_height(
                        row()
                            .key(format!("block-convert-{id_suffix}"))
                            .help(label)
                            .grow(1.0)
                            .min_w(0.0),
                        k,
                        26.0,
                        3.0,
                    )
                    .px(4.0)
                    .center()
                    .radius(5.0)
                    .fill(if active {
                        c.layer_02
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover(c.hover)
                    .press(c.pressed)
                    .child(
                        text(badge)
                            .font(crate::ui::scaled_text_style(k, 11.0, 600.0, 14.0))
                            .color(if active { c.text_base } else { c.text_muted })
                            .a11y_hidden(),
                    ),
                    label,
                    active,
                    true,
                    k,
                    move |s: &mut State, tx: &mut Tx| {
                        if let Some(doc) = s.active_document_mut() {
                            let snap = doc.snapshot_block_for_history(block_id);
                            if let Some(EditorBlock::Rich { kind, edit, .. }) =
                                doc.blocks.materialize_mut(idx)
                            {
                                *kind = kind.convert_preserving(target_kind);
                                edit.focused = true;
                                doc.focused_block = Some(block_id);
                            }
                            doc.block_menu = None;
                            doc.bump_block_rev(block_id);
                            doc.refresh_block_metadata();
                            doc.mark_blocks_modified();
                            doc.record_block_history(snap, false);
                            s.clear_overlay_focus(OverlayKind::BlockMenu);
                            tx.focus(format!("rich-block-{block_id}"), false);
                        }
                    },
                )
            };
        let mut grid_row_1 = row().w_full().gap(2.0).center_y();
        for &(id_suffix, badge, target_kind) in &CONVERT_CHOICES[..4] {
            grid_row_1 = grid_row_1.child(make_chip(id_suffix, badge, target_kind));
        }
        let mut grid_row_2 = row().w_full().gap(2.0).center_y();
        for &(id_suffix, badge, target_kind) in &CONVERT_CHOICES[4..] {
            grid_row_2 = grid_row_2.child(make_chip(id_suffix, badge, target_kind));
        }
        items = items
            .child(col().w_full().gap(2.0).child(grid_row_1).child(grid_row_2))
            .child(el().w_full().h(1.0).my(2.0).fill(hairline));
    }

    if idx > 0 {
        items = items.child(action_row(
            "block-menu-up",
            t.move_up,
            &ICON_MOVE_UP,
            false,
            Box::new(move |s: &mut State, tx| {
                let focused = if let Some(doc) = s.active_document_mut() {
                    doc.move_block_slot(idx, idx - 1);
                    doc.block_menu = None;
                    focus_rich_at(doc, idx - 1, tx)
                } else {
                    false
                };
                s.clear_overlay_focus(OverlayKind::BlockMenu);
                if !focused {
                    s.focus_validated_target(format!("block-drag-{block_id}"), true, tx);
                }
            }),
        ));
    }
    if idx + 1 < count {
        items = items.child(action_row(
            "block-menu-down",
            t.move_down,
            &ICON_MOVE_DOWN,
            false,
            Box::new(move |s: &mut State, tx| {
                let focused = if let Some(doc) = s.active_document_mut() {
                    doc.move_block_slot(idx, idx + 2);
                    doc.block_menu = None;
                    focus_rich_at(doc, idx + 1, tx)
                } else {
                    false
                };
                s.clear_overlay_focus(OverlayKind::BlockMenu);
                if !focused {
                    s.focus_validated_target(format!("block-drag-{block_id}"), true, tx);
                }
            }),
        ));
    }
    items = items.child(action_row(
        "block-menu-copy",
        t.copy_markdown,
        &ICON_COPY,
        false,
        Box::new(move |s: &mut State, tx| {
            let active_editor_key = if let Some(doc) = s.active_document_mut() {
                if let Some(content) = doc.blocks.with_block(idx, doc.focused_block, |block| {
                    crate::selection::extract_block_clipboard(block)
                }) {
                    tx.copy_rich(content);
                    doc.copied_block = Some(block_id);
                }
                doc.block_menu = None;
                if doc.active_code_block == Some(block_id) {
                    Some(format!("code-editor-{block_id}/input"))
                } else if doc.focused_block == Some(block_id) {
                    doc.blocks
                        .with_block_by_id(block_id, doc.focused_block, |b| match b {
                            EditorBlock::Rich { .. } => Some(format!("rich-block-{block_id}")),
                            EditorBlock::Table { table, .. } => {
                                let (r, c) = table.active_cell;
                                table
                                    .cell(r, c)
                                    .map(|_| crate::table::cell_key(block_id, r, c))
                            }
                            _ => None,
                        })
                        .flatten()
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(editor_key) = active_editor_key {
                s.clear_overlay_focus(OverlayKind::BlockMenu);
                s.focus_validated_target(editor_key, false, tx);
            } else {
                let fallback = format!("block-drag-{block_id}");
                s.restore_overlay_focus(OverlayKind::BlockMenu, Some(&fallback), tx);
            }
        }),
    ));
    items = items.child(action_row(
        "block-menu-duplicate",
        t.duplicate_block,
        &ICON_DUPLICATE,
        false,
        Box::new(move |s: &mut State, tx| {
            let (focused, dup_id) = if let Some(doc) = s.active_document_mut() {
                doc.duplicate_editor_block(idx);
                doc.block_menu = None;
                (focus_rich_at(doc, idx + 1, tx), doc.blocks.id_at(idx + 1))
            } else {
                (false, None)
            };
            s.clear_overlay_focus(OverlayKind::BlockMenu);
            if !focused {
                if let Some(dup_id) = dup_id {
                    s.focus_validated_target(format!("block-drag-{dup_id}"), true, tx);
                } else if let Some((fallback, kb)) = s.fallback_focus_target() {
                    tx.focus(fallback, kb);
                }
            }
        }),
    ));
    items = items
        .child(el().w_full().h(1.0).my(2.0).fill(hairline))
        .child(action_row(
            "block-menu-delete",
            t.delete,
            &ICON_TRASH,
            true,
            Box::new(move |s: &mut State, tx| {
                let (focused, fallback_id) = if let Some(doc) = s.active_document_mut() {
                    doc.delete_editor_block(idx);
                    doc.block_menu = None;
                    let len = doc.blocks.len();
                    if len > 0 {
                        let target_idx = idx.min(len - 1);
                        (
                            focus_rich_at(doc, target_idx, tx),
                            doc.blocks.id_at(target_idx),
                        )
                    } else {
                        (false, None)
                    }
                } else {
                    (false, None)
                };
                s.clear_overlay_focus(OverlayKind::BlockMenu);
                if !focused {
                    if let Some(target_id) = fallback_id {
                        s.focus_validated_target(format!("block-drag-{target_id}"), true, tx);
                    } else if let Some((fallback, kb)) = s.fallback_focus_target() {
                        tx.focus(fallback, kb);
                    }
                }
            }),
        ));

    let menu_w = crate::ui::scaled_width(k, if rich_kind.is_some() { 156.0 } else { 140.0 });
    let menu = col()
        .key("block-menu")
        .role("menu")
        .label(t.block_menu_label)
        .w(menu_w)
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(c.bg_base)
        .border(1.0, hairline)
        .child(items);
    let menu = k
        .elevate(menu, &k.elevation.overlay)
        .anchored_fit(
            format!("block-drag-{block_id}"),
            Side::Bottom,
            Align::Start,
            4.0,
        )
        .modal_tx(true, |s: &mut State, tx: &mut Tx| {
            s.dismiss_block_menu(tx);
        });
    overlays.push(menu);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_md::new_rich_edit;

    #[test]
    fn slash_commands_filter_by_alias_label_and_markdown_hint() {
        assert_eq!(filter_commands("").len(), ALL_COMMANDS.len());
        assert_eq!(filter_commands("h2"), vec![SlashCommand::Heading2]);
        assert_eq!(filter_commands("code"), vec![SlashCommand::CodeBlock]);
        assert_eq!(filter_commands("todo"), vec![SlashCommand::TaskList]);
        assert_eq!(filter_commands("表格"), vec![SlashCommand::Table]);
        assert!(filter_commands("zzzz").is_empty());
    }

    #[test]
    fn active_slash_query_respects_dismissed_flag_and_multiline() {
        let block = EditorBlock::Rich {
            id: 5,
            kind: RichBlockKind::Paragraph,
            edit: new_rich_edit("/h2", Vec::new()),
        };
        assert_eq!(active_slash_query(&block, None), Some("h2"));
        assert_eq!(active_slash_query(&block, Some(5)), None);
        assert_eq!(active_slash_query(&block, Some(99)), Some("h2"));

        let empty_slash = EditorBlock::Rich {
            id: 6,
            kind: RichBlockKind::Paragraph,
            edit: new_rich_edit("/", Vec::new()),
        };
        assert_eq!(active_slash_query(&empty_slash, None), Some(""));

        let multiline = EditorBlock::Rich {
            id: 7,
            kind: RichBlockKind::Paragraph,
            edit: new_rich_edit("/a\nb", Vec::new()),
        };
        assert_eq!(active_slash_query(&multiline, None), None);
    }

    #[test]
    fn active_slash_query_gates_to_paragraphs_and_command_tokens() {
        for kind in [
            RichBlockKind::Heading(1),
            RichBlockKind::Heading(2),
            RichBlockKind::Bullet {
                level: 0,
                heading: None,
            },
            RichBlockKind::Numbered {
                level: 0,
                heading: None,
            },
            RichBlockKind::Task {
                level: 0,
                checked: false,
            },
            RichBlockKind::Quote {
                heading: None,
                alert: None,
            },
        ] {
            let block = EditorBlock::Rich {
                id: 10,
                kind,
                edit: new_rich_edit("/h2", Vec::new()),
            };
            assert_eq!(
                active_slash_query(&block, None),
                None,
                "non-paragraph kind {kind:?} must not trigger slash query"
            );
        }

        for rejected in [
            "/usr/local/bin",
            "/api/v1/users",
            "//",
            "/ ",
            "/ h2",
            "/\tcode",
        ] {
            let block = EditorBlock::Rich {
                id: 11,
                kind: RichBlockKind::Paragraph,
                edit: new_rich_edit(rejected, Vec::new()),
            };
            assert_eq!(
                active_slash_query(&block, None),
                None,
                "input {rejected:?} must not trigger slash query"
            );
        }

        let mut selected_edit = new_rich_edit("/note", Vec::new());
        selected_edit.anchor = 1;
        selected_edit.focus = 5;
        let selected_block = EditorBlock::Rich {
            id: 12,
            kind: RichBlockKind::Paragraph,
            edit: selected_edit,
        };
        assert_eq!(active_slash_query(&selected_block, None), None);
    }

    #[test]
    fn slash_filter_matches_gfm_alert_commands() {
        let all_alerts = filter_commands("alert");
        assert_eq!(
            all_alerts,
            vec![
                SlashCommand::AlertNote,
                SlashCommand::AlertTip,
                SlashCommand::AlertImportant,
                SlashCommand::AlertWarning,
                SlashCommand::AlertCaution,
            ]
        );
        assert!(filter_commands("note").contains(&SlashCommand::AlertNote));
        assert!(filter_commands("tip").contains(&SlashCommand::AlertTip));
        assert!(filter_commands("important").contains(&SlashCommand::AlertImportant));
        assert!(filter_commands("warning").contains(&SlashCommand::AlertWarning));
        assert!(filter_commands("caution").contains(&SlashCommand::AlertCaution));
        assert!(filter_commands("注意").contains(&SlashCommand::AlertNote));
        assert!(filter_commands("警告").contains(&SlashCommand::AlertWarning));
    }

    #[test]
    fn slash_filter_matches_toc_command() {
        assert_eq!(SlashCommand::Toc.id(), "toc");
        assert_eq!(SlashCommand::Toc.hint(), "[TOC]");
        assert!(filter_commands("toc").contains(&SlashCommand::Toc));
        assert!(filter_commands("[toc]").contains(&SlashCommand::Toc));
        assert!(filter_commands("contents").contains(&SlashCommand::Toc));
        assert!(filter_commands("目录").contains(&SlashCommand::Toc));
        assert!(filter_commands("mulu").contains(&SlashCommand::Toc));
    }
}
